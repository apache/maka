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

import * as pdfjsLib from 'pdfjs-dist/legacy/build/pdf.mjs';
import type {
  PDFDocumentLoadingTask,
  PDFDocumentProxy,
  PDFPageProxy,
  RenderTask,
} from 'pdfjs-dist/types/src/display/api';

import { PdfFindText } from './pdfFindText';
import { createPdfSelection } from './pdfSelection';
import type { PdfSelectionCommand, ViewerInboundMessage } from './pdfTransport';

type ZoomMode = 'fit-width' | 'custom';

type ThemePalette = {
  background: string;
  surface: string;
  text: string;
  muted: string;
  border: string;
  accent: string;
  isDark: boolean;
};

type HostToViewerMessage =
  | PdfSelectionCommand
  | {
      type: 'open';
      docId: number;
      totalBytes: number;
      initialChunkBase64: string;
      theme?: ThemePalette;
    }
  | {
      type: 'range_response';
      docId: number;
      requestId: number;
      dataBase64: string;
    }
  | {
      type: 'range_error';
      docId: number;
      requestId: number;
      code: 'version_mismatch' | 'absent' | 'unsupported' | 'load_failed';
      message: string;
    }
  | { type: 'theme'; palette: ThemePalette }
  | { type: 'goto_page'; page: number }
  | { type: 'zoom'; mode: ZoomMode; scale?: number }
  | { type: 'search'; query: string }
  | { type: 'search_navigate'; direction: 'next' | 'prev' }
  | { type: 'search_clear' }
  | { type: 'dispose' };

type PageRecord = {
  pageNumber: number;
  container: HTMLDivElement;
  canvas: HTMLCanvasElement;
  textLayerDiv: HTMLDivElement;
  badge: HTMLDivElement;
  renderTask: RenderTask | null;
  textLayer: InstanceType<typeof pdfjsLib.TextLayer> | null;
  renderedScale: number;
  renderingScale: number;
  rendering: boolean;
  pageWidthPt: number;
  pageHeightPt: number;
};

type SearchMatch = {
  pageNumber: number;
  start: number;
  end: number;
  occurrenceInPage: number;
};

const MIN_SCALE = 0.25;
const MAX_SCALE = 4.0;
const RANGE_CHUNK_SIZE = 65536;
// Align each bridge request with agent.readFileRange's 256 KiB ceiling so Host avoids multi-MiB reassembly.
const MAX_RANGE_REQUEST_BYTES = 256 * 1024;
const EVICT_DISTANCE_PAGES = 12;
const MAX_CACHED_TEXT_PAGES = 64;
const MAX_SEARCH_MATCHES = 1000;
const CONTAINER_HORIZONTAL_PADDING = 40;

// Block popups and navigation inside the sandboxed PDF frame.
try {
  Object.defineProperty(window, 'open', {
    value: () => null,
    configurable: false,
    writable: false,
  });
} catch {
  // Some WebView runtimes freeze window.open.
}

document.addEventListener(
  'click',
  (event) => {
    const target = event.target as HTMLElement | null;
    if (target?.closest?.('a[href]')) {
      event.preventDefault();
      event.stopPropagation();
    }
  },
  true,
);

window.addEventListener(
  'keydown',
  (event) => {
    if ((event.metaKey || event.ctrlKey) && !event.altKey && event.key.toLowerCase() === 'f') {
      event.preventDefault();
      event.stopPropagation();
      sendToHost({ type: 'open_find' });
    }
  },
  true,
);

const nshBridge = () => (window as unknown as { nsh?: { postMessage(data: string): void } }).nsh;

function sendToHost(payload: ViewerInboundMessage): void {
  const bridge = nshBridge();
  if (!bridge) return;
  bridge.postMessage(JSON.stringify(payload));
}

function decodeBase64(base64: string): Uint8Array {
  if (!base64) return new Uint8Array(0);
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

function clampScale(scale: number): number {
  if (!Number.isFinite(scale)) return 1;
  return Math.max(MIN_SCALE, Math.min(MAX_SCALE, Math.round(scale * 1000) / 1000));
}

// Desktop loads from a same-origin loopback server and uses a real module worker.
// Web srcdoc preloads pdf.worker.classic.js on globalThis.pdfjsWorker so opaque-origin
// iframes avoid cross-origin Worker SecurityError while staying strictly CSP-compliant.
const hasClassicWorker = Boolean(
  (globalThis as unknown as { pdfjsWorker?: { WorkerMessageHandler?: unknown } }).pdfjsWorker
    ?.WorkerMessageHandler,
);
if (!hasClassicWorker) {
  pdfjsLib.GlobalWorkerOptions.workerSrc = './pdf.worker.mjs';
}

class BridgeRangeTransport extends pdfjsLib.PDFDataRangeTransport {
  private readonly docId: number;
  private readonly onError: (code: 'version_mismatch' | 'load_failed', message: string) => void;
  private nextRequestId = 1;
  private readonly pending = new Map<number, { begin: number; end: number }>();
  private aborted = false;

  constructor(
    docId: number,
    length: number,
    initialData: Uint8Array | null,
    onError: (code: 'version_mismatch' | 'load_failed', message: string) => void,
  ) {
    super(length, initialData);
    this.docId = docId;
    this.onError = onError;
  }

  override requestDataRange(begin: number, end: number): void {
    if (this.aborted) return;
    const clampedBegin = Math.max(0, Math.min(this.length, Math.floor(begin)));
    const clampedEnd = Math.max(clampedBegin, Math.min(this.length, Math.floor(end)));
    const totalLimit = clampedEnd - clampedBegin;
    if (totalLimit <= 0) {
      this.onDataRange(clampedBegin, new Uint8Array(0));
      return;
    }
    for (let cursor = clampedBegin; cursor < clampedEnd; cursor += MAX_RANGE_REQUEST_BYTES) {
      const chunkEnd = Math.min(clampedEnd, cursor + MAX_RANGE_REQUEST_BYTES);
      const requestId = this.nextRequestId;
      this.nextRequestId += 1;
      this.pending.set(requestId, { begin: cursor, end: chunkEnd });
      sendToHost({
        type: 'range_request',
        docId: this.docId,
        requestId,
        offset: cursor,
        limit: chunkEnd - cursor,
      });
    }
  }

  resolveRange(requestId: number, dataBase64: string): void {
    if (this.aborted) return;
    const req = this.pending.get(requestId);
    if (!req) return;
    this.pending.delete(requestId);
    const bytes = decodeBase64(dataBase64);
    this.onDataRange(req.begin, bytes);
  }

  rejectRange(
    requestId: number,
    code: 'version_mismatch' | 'absent' | 'unsupported' | 'load_failed',
    message: string,
  ): void {
    if (this.aborted) return;
    this.pending.delete(requestId);
    this.aborted = true;
    this.pending.clear();
    try {
      super.abort();
    } catch {
      // Ignore secondary transport cleanup errors.
    }
    this.onError(code === 'version_mismatch' ? 'version_mismatch' : 'load_failed', message);
  }

  override abort(): void {
    this.aborted = true;
    this.pending.clear();
    super.abort();
  }
}

const container = document.getElementById('viewer-container') as HTMLDivElement;
const pagesRoot = document.getElementById('pages') as HTMLDivElement;

let activeDocId = 0;
let openSeq = 0;
let loadingTask: PDFDocumentLoadingTask | null = null;
let pdfDoc: PDFDocumentProxy | null = null;
let transport: BridgeRangeTransport | null = null;
let pages: PageRecord[] = [];
let selection: ReturnType<typeof createPdfSelection> | null = null;
const visiblePages = new Set<number>();
let intersectionObserver: IntersectionObserver | null = null;
let resizeObserver: ResizeObserver | null = null;
let currentPage = 1;
let zoomMode: ZoomMode = 'fit-width';
let currentScale = 1.0;
let defaultPageWidthPt = 612;
let defaultPageHeightPt = 792;
let scrollRaf = 0;
let resizeRaf = 0;
let searchGeneration = 0;
let searchQuery = '';
let searchMatches: SearchMatch[] = [];
let activeMatchIndex = -1;
let pendingScrollToActiveMatchPage: number | null = null;
const pageTextCache = new Map<number, string>();

function applyTheme(palette: ThemePalette): void {
  const rootStyle = document.documentElement.style;
  rootStyle.setProperty('--pdf-bg', palette.background);
  rootStyle.setProperty('--pdf-surface', palette.surface);
  rootStyle.setProperty('--pdf-text', palette.text);
  rootStyle.setProperty('--pdf-muted', palette.muted);
  rootStyle.setProperty('--pdf-border', palette.border);
  rootStyle.setProperty('--pdf-accent', palette.accent);
  rootStyle.setProperty(
    '--pdf-shadow',
    palette.isDark
      ? '0 4px 16px rgba(0, 0, 0, 0.45), 0 0 0 1px rgba(255, 255, 255, 0.08)'
      : '0 2px 10px rgba(0, 0, 0, 0.08), 0 0 0 1px rgba(0, 0, 0, 0.06)',
  );
}

function computeFitWidthScale(pageWidthPt: number): number {
  const available = Math.max(200, container.clientWidth - CONTAINER_HORIZONTAL_PADDING);
  return clampScale(available / Math.max(1, pageWidthPt));
}

function clearPageRender(record: PageRecord): void {
  selection?.unmount(record);
  if (record.renderTask) {
    try {
      record.renderTask.cancel();
    } catch {
      // Ignore already-settled render tasks.
    }
    record.renderTask = null;
  }
  if (record.textLayer) {
    try {
      record.textLayer.cancel();
    } catch {
      // Ignore already-canceled text layers.
    }
    record.textLayer = null;
  }
  record.rendering = false;
  record.renderingScale = 0;
  record.renderedScale = 0;
  record.canvas.width = 0;
  record.canvas.height = 0;
  record.textLayerDiv.replaceChildren();
  record.container.dataset.rendered = 'false';
}

function updatePageShellDimensions(record: PageRecord): void {
  const width = Math.max(1, Math.floor(record.pageWidthPt * currentScale));
  const height = Math.max(1, Math.floor(record.pageHeightPt * currentScale));
  record.container.style.width = width + 'px';
  record.container.style.height = height + 'px';
}

async function disposeActiveDocument(): Promise<void> {
  selection?.dispose();
  selection = null;
  searchGeneration += 1;
  searchQuery = '';
  searchMatches = [];
  activeMatchIndex = -1;
  pendingScrollToActiveMatchPage = null;
  pageTextCache.clear();
  visiblePages.clear();

  if (scrollRaf) {
    cancelAnimationFrame(scrollRaf);
    scrollRaf = 0;
  }
  if (resizeRaf) {
    cancelAnimationFrame(resizeRaf);
    resizeRaf = 0;
  }
  if (intersectionObserver) {
    intersectionObserver.disconnect();
    intersectionObserver = null;
  }
  if (resizeObserver) {
    resizeObserver.disconnect();
    resizeObserver = null;
  }

  for (const record of pages) {
    clearPageRender(record);
  }
  pages = [];
  pagesRoot.replaceChildren();

  const prevTransport = transport;
  transport = null;
  if (prevTransport) {
    try {
      prevTransport.abort();
    } catch {
      // Ignore abort errors during cleanup.
    }
  }

  const prevTask = loadingTask;
  loadingTask = null;
  pdfDoc = null;

  if (prevTask) {
    try {
      await prevTask.destroy();
    } catch {
      // Ignore destroy errors.
    }
  }
}

function classifyPdfError(err: unknown): {
  code: 'password' | 'invalid' | 'load_failed';
  message: string;
} {
  if (err && typeof err === 'object') {
    const name = String((err as { name?: unknown }).name ?? '');
    const msg = String((err as { message?: unknown }).message ?? '');
    if (name === 'PasswordException') {
      return {
        code: 'password',
        message: 'This PDF is password-protected and cannot be previewed inline.',
      };
    }
    if (name === 'InvalidPDFException' || name === 'FormatError' || /invalid pdf/i.test(msg)) {
      return {
        code: 'invalid',
        message: 'This file is not a valid PDF document or appears corrupted.',
      };
    }
    if (msg) {
      return { code: 'load_failed', message: msg };
    }
  }
  return { code: 'load_failed', message: 'Could not render this PDF document.' };
}

function applyHighlightsToPage(record: PageRecord): void {
  applyFindMatches(record);
  selection?.redraw(record);
}

function foldFindText(text: string): string {
  // Lowercasing Σ depends on whether it ends a word, which can differ in a search prefix.
  return text.toLowerCase().replace(/ς/g, 'σ');
}

function applyFindMatches(record: PageRecord): void {
  const nodes = Array.from(
    record.textLayerDiv.querySelectorAll<HTMLSpanElement | HTMLBRElement>(
      'span:not(.markedContent), br',
    ),
  );
  if (!nodes.length) return;

  const leafSpans: Array<{ span: HTMLSpanElement; raw: string; start: number; end: number }> = [];
  const text = new PdfFindText();
  for (const span of nodes) {
    if (span instanceof HTMLBRElement) {
      text.endLine();
      continue;
    }
    if (span.dataset.rawText !== undefined) {
      selection?.beforeTextChange(span);
      span.textContent = span.dataset.rawText;
      delete span.dataset.rawText;
    }
    if (span.childElementCount > 0) continue;
    const raw = span.textContent ?? '';
    if (!raw) continue;
    const start = text.append(raw);
    leafSpans.push({ span, raw, start, end: start + raw.length });
  }

  if (!searchQuery || !searchMatches.length || !leafSpans.length) return;
  const needle = foldFindText(searchQuery);
  if (!needle) return;

  const pageMatches: Array<{ start: number; end: number; active: boolean }> = [];
  for (let i = 0; i < searchMatches.length; i += 1) {
    const m = searchMatches[i];
    if (m.pageNumber === record.pageNumber) {
      pageMatches.push({ start: m.start, end: m.end, active: i === activeMatchIndex });
    }
  }
  if (!pageMatches.length) return;

  // Verify the flat concatenated TextLayer stream matches our search offsets; if a PDF's
  // TextLayer ever alters spacing, fall back to re-locating occurrences in the DOM stream.
  const domText = text.toString();
  const domTextLower = foldFindText(domText);
  let effectiveMatches = pageMatches;
  const offsetsAligned = pageMatches.every(
    (m) => m.end <= domTextLower.length && domTextLower.slice(m.start, m.end) === needle,
  );
  if (!offsetsAligned) {
    const activeEntry = pageMatches.findIndex((m) => m.active);
    effectiveMatches = [];
    let idx = 0;
    let occ = 0;
    while ((idx = domTextLower.indexOf(needle, idx)) !== -1) {
      effectiveMatches.push({
        start: idx,
        end: idx + needle.length,
        active: occ === activeEntry,
      });
      occ += 1;
      idx += needle.length;
    }
    if (!effectiveMatches.length) return;
  }

  // Unicode lowercasing can expand one character (İ → i + combining dot) into two UTF-16 units.
  if (domTextLower.length !== domText.length) {
    let raw = 0;
    let lower = 0;
    let index = 0;
    for (const ch of domText) {
      const match = effectiveMatches[index];
      if (!match) break;
      const next = lower + ch.toLowerCase().length;
      if (lower <= match.start && match.start < next) match.start = raw;
      raw += ch.length;
      if (match.end <= next) {
        match.end = raw;
        index += 1;
      }
      lower = next;
    }
  }

  let matchCursor = 0;
  for (const entry of leafSpans) {
    while (
      matchCursor < effectiveMatches.length &&
      effectiveMatches[matchCursor].end <= entry.start
    ) {
      matchCursor += 1;
    }
    if (matchCursor >= effectiveMatches.length) break;
    if (effectiveMatches[matchCursor].start >= entry.end) continue;

    entry.span.dataset.rawText = entry.raw;
    const frag = document.createDocumentFragment();
    let localPos = 0;
    let idx = matchCursor;
    while (idx < effectiveMatches.length && effectiveMatches[idx].start < entry.end) {
      const m = effectiveMatches[idx];
      const segStart = Math.max(0, m.start - entry.start);
      const segEnd = Math.min(entry.raw.length, m.end - entry.start);
      if (segStart > localPos) {
        frag.appendChild(document.createTextNode(entry.raw.slice(localPos, segStart)));
      }
      if (segEnd > segStart) {
        const mark = document.createElement('mark');
        mark.className = m.active ? 'pdf-match pdf-match-active' : 'pdf-match';
        mark.textContent = entry.raw.slice(segStart, segEnd);
        frag.appendChild(mark);
        localPos = segEnd;
      }
      if (m.end <= entry.end) {
        idx += 1;
      } else {
        break;
      }
    }
    if (localPos < entry.raw.length) {
      frag.appendChild(document.createTextNode(entry.raw.slice(localPos)));
    }
    selection?.beforeTextChange(entry.span);
    entry.span.replaceChildren(frag);
  }
}

async function renderPage(record: PageRecord, docId: number): Promise<void> {
  if (!pdfDoc || docId !== activeDocId) return;
  if (
    Math.abs(record.renderedScale - currentScale) < 0.001 ||
    (record.rendering && Math.abs(record.renderingScale - currentScale) < 0.001)
  ) {
    return;
  }

  clearPageRender(record);
  const targetScale = currentScale;
  record.rendering = true;
  record.renderingScale = targetScale;

  let page: PDFPageProxy | null = null;
  try {
    page = await pdfDoc.getPage(record.pageNumber);
    if (!pdfDoc || docId !== activeDocId || Math.abs(currentScale - targetScale) > 0.001) {
      return;
    }

    const unscaled = page.getViewport({ scale: 1 });
    if (record.pageWidthPt !== unscaled.width || record.pageHeightPt !== unscaled.height) {
      selection?.dock();
      // A late page size can shift the pinned passage even after its text has rendered.
      const anchor = selection?.restoreAnchor;
      const before = anchor?.getBoundingClientRect();
      record.pageWidthPt = unscaled.width;
      record.pageHeightPt = unscaled.height;
      updatePageShellDimensions(record);
      if (anchor && before && before.top < innerHeight && before.bottom > 0) {
        const after = anchor.getBoundingClientRect();
        container.scrollBy(after.left - before.left, after.top - before.top);
      }
    }

    const viewport = page.getViewport({ scale: targetScale });
    const dpr = Math.min(window.devicePixelRatio || 1, 3);
    const canvas = record.canvas;
    canvas.width = Math.max(1, Math.floor(viewport.width * dpr));
    canvas.height = Math.max(1, Math.floor(viewport.height * dpr));
    canvas.style.width = Math.floor(viewport.width) + 'px';
    canvas.style.height = Math.floor(viewport.height) + 'px';

    const ctx = canvas.getContext('2d', { alpha: false });
    if (!ctx) {
      record.rendering = false;
      record.renderingScale = 0;
      return;
    }

    const transform = dpr !== 1 ? [dpr, 0, 0, dpr, 0, 0] : undefined;
    const renderTask = page.render({
      canvas,
      canvasContext: ctx,
      viewport,
      transform,
    });
    record.renderTask = renderTask;
    await renderTask.promise;
    if (!pdfDoc || docId !== activeDocId || record.renderTask !== renderTask) return;
    record.renderTask = null;

    record.textLayerDiv.replaceChildren();
    pdfjsLib.setLayerDimensions(record.textLayerDiv, viewport);
    // PDF.js v5 TextLayer computes font-size from --total-scale-factor, which setLayerDimensions does not set.
    record.textLayerDiv.style.setProperty(
      '--total-scale-factor',
      String(viewport.scale * viewport.userUnit),
    );
    const textLayer = new pdfjsLib.TextLayer({
      textContentSource: page.streamTextContent(),
      container: record.textLayerDiv,
      viewport,
    });
    record.textLayer = textLayer;
    await textLayer.render();
    if (!pdfDoc || docId !== activeDocId || record.textLayer !== textLayer) return;

    record.renderedScale = targetScale;
    record.rendering = false;
    record.renderingScale = 0;
    record.container.dataset.rendered = 'true';
    if (!searchQuery) selection?.redraw(record);
    if (searchQuery) {
      applyHighlightsToPage(record);
      if (pendingScrollToActiveMatchPage === record.pageNumber) {
        pendingScrollToActiveMatchPage = null;
        const activeMark = record.textLayerDiv.querySelector(
          '.pdf-match-active',
        ) as HTMLElement | null;
        if (activeMark) {
          activeMark.scrollIntoView({ block: 'center', inline: 'nearest' });
        }
      }
    }
  } catch (err) {
    if (err && typeof err === 'object') {
      const name = String((err as { name?: unknown }).name ?? '');
      if (name === 'RenderingCancelledException' || name === 'AbortException') {
        return;
      }
    }
    record.rendering = false;
    record.renderingScale = 0;
  } finally {
    if (page) {
      try {
        page.cleanup();
      } catch {
        // Ignore page cleanup errors.
      }
    }
  }
}

function evictDistantPages(): void {
  for (const record of pages) {
    if (
      !visiblePages.has(record.pageNumber) &&
      Math.abs(record.pageNumber - currentPage) > EVICT_DISTANCE_PAGES &&
      (record.renderedScale > 0 || record.rendering)
    ) {
      clearPageRender(record);
    }
  }
}

function updateCurrentPageFromScroll(): void {
  if (!pages.length || !pdfDoc) return;
  const viewTop = container.scrollTop;
  const viewMid = viewTop + container.clientHeight * 0.35;
  let bestPage = currentPage;
  let bestDistance = Number.POSITIVE_INFINITY;
  for (const record of pages) {
    const top = record.container.offsetTop;
    const bottom = top + record.container.offsetHeight;
    if (viewMid >= top && viewMid <= bottom) {
      bestPage = record.pageNumber;
      break;
    }
    const dist = Math.min(Math.abs(viewMid - top), Math.abs(viewMid - bottom));
    if (dist < bestDistance) {
      bestDistance = dist;
      bestPage = record.pageNumber;
    }
  }
  if (bestPage !== currentPage) {
    currentPage = bestPage;
    sendToHost({
      type: 'page_change',
      docId: activeDocId,
      currentPage,
      pageCount: pages.length,
    });
    evictDistantPages();
  }
}

function scrollToPage(pageNumber: number): void {
  if (!pages.length) return;
  const clamped = Math.max(1, Math.min(pages.length, Math.floor(pageNumber)));
  const record = pages[clamped - 1];
  if (!record) return;
  selection?.cancelReveal();
  container.scrollTop = Math.max(0, record.container.offsetTop - 12);
  if (clamped !== currentPage) {
    currentPage = clamped;
    sendToHost({
      type: 'page_change',
      docId: activeDocId,
      currentPage,
      pageCount: pages.length,
    });
  }
  void renderPage(record, activeDocId);
}

function rerenderVisiblePages(): void {
  if (!pdfDoc || !pages.length) return;
  for (const record of pages) {
    updatePageShellDimensions(record);
  }
  for (const pageNum of visiblePages) {
    const record = pages[pageNum - 1];
    if (record) void renderPage(record, activeDocId);
  }
  const active = pages[currentPage - 1];
  if (active && !visiblePages.has(currentPage)) {
    void renderPage(active, activeDocId);
  }
}

function setZoom(mode: ZoomMode, requestedScale?: number): void {
  if (!pdfDoc || !pages.length) {
    zoomMode = mode;
    if (requestedScale !== undefined) currentScale = clampScale(requestedScale);
    return;
  }
  selection?.dock();
  const prevPage = currentPage;
  const prevRecord = pages[prevPage - 1];
  const prevOffsetRatio =
    prevRecord && prevRecord.container.offsetHeight > 0
      ? (container.scrollTop - prevRecord.container.offsetTop) / prevRecord.container.offsetHeight
      : 0;

  zoomMode = mode;
  currentScale =
    mode === 'fit-width'
      ? computeFitWidthScale(prevRecord?.pageWidthPt ?? defaultPageWidthPt)
      : clampScale(requestedScale ?? currentScale);

  rerenderVisiblePages();
  if (prevRecord) {
    container.scrollTop = Math.max(
      0,
      prevRecord.container.offsetTop + prevOffsetRatio * prevRecord.container.offsetHeight,
    );
  }
  sendToHost({
    type: 'scale_change',
    docId: activeDocId,
    scale: currentScale,
    zoomMode,
  });
}

async function getPageText(pageNumber: number, docId: number): Promise<string> {
  const cached = pageTextCache.get(pageNumber);
  if (cached !== undefined) return cached;
  if (!pdfDoc || docId !== activeDocId) return '';
  const page = await pdfDoc.getPage(pageNumber);
  try {
    const content = await page.getTextContent();
    const text = new PdfFindText();
    for (const item of content.items) {
      if (!('str' in item)) continue;
      text.append(item.str);
      if (item.hasEOL) text.endLine();
    }
    const joined = text.toString();
    if (docId === activeDocId && pageNumber <= MAX_CACHED_TEXT_PAGES) {
      pageTextCache.set(pageNumber, joined);
    }
    return joined;
  } finally {
    try {
      page.cleanup();
    } catch {
      // Ignore cleanup errors.
    }
  }
}

function focusActiveMatch(): void {
  for (const record of pages) {
    if (record.renderedScale > 0) applyHighlightsToPage(record);
  }
  const match = activeMatchIndex >= 0 ? searchMatches[activeMatchIndex] : undefined;
  if (!match) {
    pendingScrollToActiveMatchPage = null;
    return;
  }
  const record = pages[match.pageNumber - 1];
  if (!record) return;
  pendingScrollToActiveMatchPage = match.pageNumber;
  scrollToPage(match.pageNumber);
  if (record.renderedScale > 0) {
    const activeMark = record.textLayerDiv.querySelector('.pdf-match-active') as HTMLElement | null;
    if (activeMark) {
      pendingScrollToActiveMatchPage = null;
      activeMark.scrollIntoView({ block: 'center', inline: 'nearest' });
    }
  }
}

async function runSearch(query: string): Promise<void> {
  const docId = activeDocId;
  const gen = (searchGeneration += 1);
  const trimmed = query.trim();
  searchQuery = trimmed;
  searchMatches = [];
  activeMatchIndex = -1;
  pendingScrollToActiveMatchPage = null;

  if (!trimmed || !pdfDoc) {
    for (const record of pages) {
      if (record.renderedScale > 0) applyHighlightsToPage(record);
    }
    sendToHost({
      type: 'search_state',
      docId,
      query: trimmed,
      matchIndex: 0,
      matchCount: 0,
      searching: false,
    });
    return;
  }

  sendToHost({
    type: 'search_state',
    docId,
    query: trimmed,
    matchIndex: 0,
    matchCount: 0,
    searching: true,
  });

  const needle = foldFindText(trimmed);
  const matches: SearchMatch[] = [];

  for (let p = 1; p <= pages.length; p += 1) {
    if (gen !== searchGeneration || docId !== activeDocId || !pdfDoc) return;
    let pageText: string;
    try {
      pageText = await getPageText(p, docId);
    } catch {
      continue;
    }
    if (gen !== searchGeneration || docId !== activeDocId) return;
    const hay = foldFindText(pageText);
    let idx = 0;
    let occurrenceInPage = 0;
    while ((idx = hay.indexOf(needle, idx)) !== -1) {
      matches.push({
        pageNumber: p,
        start: idx,
        end: idx + needle.length,
        occurrenceInPage,
      });
      occurrenceInPage += 1;
      idx += needle.length;
      if (matches.length >= MAX_SEARCH_MATCHES) break;
    }
    if (matches.length >= MAX_SEARCH_MATCHES) break;
    if ((p - 1) % 8 === 7) {
      sendToHost({
        type: 'search_state',
        docId,
        query: trimmed,
        matchIndex: matches.length > 0 ? 1 : 0,
        matchCount: matches.length,
        searching: true,
      });
      await new Promise<void>((resolve) => setTimeout(resolve, 0));
    }
  }

  if (gen !== searchGeneration || docId !== activeDocId) return;
  searchMatches = matches;
  const firstFromCurrent = matches.findIndex((m) => m.pageNumber >= currentPage);
  activeMatchIndex = matches.length > 0 ? (firstFromCurrent >= 0 ? firstFromCurrent : 0) : -1;
  sendToHost({
    type: 'search_state',
    docId,
    query: trimmed,
    matchIndex: activeMatchIndex >= 0 ? activeMatchIndex + 1 : 0,
    matchCount: matches.length,
    searching: false,
  });
  focusActiveMatch();
}

function navigateSearch(direction: 'next' | 'prev'): void {
  if (!searchMatches.length) return;
  if (direction === 'next') {
    activeMatchIndex = (activeMatchIndex + 1) % searchMatches.length;
  } else {
    activeMatchIndex = (activeMatchIndex - 1 + searchMatches.length) % searchMatches.length;
  }
  sendToHost({
    type: 'search_state',
    docId: activeDocId,
    query: searchQuery,
    matchIndex: activeMatchIndex + 1,
    matchCount: searchMatches.length,
    searching: false,
  });
  focusActiveMatch();
}

async function openDocument(
  docId: number,
  totalBytes: number,
  initialChunkBase64: string,
  theme?: ThemePalette,
): Promise<void> {
  const seq = (openSeq += 1);
  activeDocId = docId;
  await disposeActiveDocument();
  if (seq !== openSeq || docId !== activeDocId) return;
  if (theme) applyTheme(theme);

  if (totalBytes <= 0) {
    sendToHost({
      type: 'error',
      docId,
      code: 'invalid',
      message: 'This PDF file is empty.',
    });
    return;
  }

  const initialBytes = decodeBase64(initialChunkBase64);
  let fatalReported = false;
  const reportError = (
    code: 'password' | 'invalid' | 'version_mismatch' | 'load_failed',
    message: string,
  ) => {
    if (fatalReported || docId !== activeDocId) return;
    fatalReported = true;
    sendToHost({ type: 'error', docId, code, message });
  };

  const rangeTransport = new BridgeRangeTransport(
    docId,
    totalBytes,
    initialBytes.byteLength > 0 ? initialBytes : null,
    (code, msg) => reportError(code, msg),
  );
  transport = rangeTransport;

  const task = pdfjsLib.getDocument({
    range: rangeTransport,
    rangeChunkSize: RANGE_CHUNK_SIZE,
    disableAutoFetch: true,
    disableStream: true,
    enableXfa: false,
    useSystemFonts: true,
    verbosity: pdfjsLib.VerbosityLevel.ERRORS,
  });
  loadingTask = task;

  let doc: PDFDocumentProxy;
  try {
    doc = await task.promise;
  } catch (err) {
    if (docId !== activeDocId) return;
    const classified = classifyPdfError(err);
    reportError(classified.code, classified.message);
    return;
  }

  if (docId !== activeDocId) {
    await task.destroy().catch(() => {});
    return;
  }
  pdfDoc = doc;

  try {
    const firstPage = await doc.getPage(1);
    const vp = firstPage.getViewport({ scale: 1 });
    defaultPageWidthPt = vp.width || 612;
    defaultPageHeightPt = vp.height || 792;
    firstPage.cleanup();
  } catch {
    defaultPageWidthPt = 612;
    defaultPageHeightPt = 792;
  }

  if (docId !== activeDocId) return;

  currentPage = 1;
  zoomMode = 'fit-width';
  currentScale = computeFitWidthScale(defaultPageWidthPt);

  const fragment = document.createDocumentFragment();
  const nextPages: PageRecord[] = [];
  for (let i = 1; i <= doc.numPages; i += 1) {
    const pageEl = document.createElement('div');
    pageEl.className = 'pdf-page';
    pageEl.dataset.page = String(i);
    pageEl.dataset.rendered = 'false';

    const canvas = document.createElement('canvas');
    canvas.className = 'pdf-page-canvas';

    const textLayerDiv = document.createElement('div');
    textLayerDiv.className = 'textLayer';

    const badge = document.createElement('div');
    badge.className = 'pdf-page-badge';
    badge.textContent = String(i);

    pageEl.append(canvas, textLayerDiv, badge);
    const record: PageRecord = {
      pageNumber: i,
      container: pageEl,
      canvas,
      textLayerDiv,
      badge,
      renderTask: null,
      textLayer: null,
      renderedScale: 0,
      renderingScale: 0,
      rendering: false,
      pageWidthPt: defaultPageWidthPt,
      pageHeightPt: defaultPageHeightPt,
    };
    updatePageShellDimensions(record);
    nextPages.push(record);
    fragment.appendChild(pageEl);
  }
  pages = nextPages;
  selection = createPdfSelection(docId, pages, sendToHost, scrollToPage);
  pagesRoot.replaceChildren(fragment);
  container.scrollTop = 0;

  intersectionObserver = new IntersectionObserver(
    (entries) => {
      if (docId !== activeDocId) return;
      for (const entry of entries) {
        const pageNum = Number((entry.target as HTMLElement).dataset.page);
        if (!Number.isInteger(pageNum) || pageNum < 1) continue;
        if (entry.isIntersecting) {
          visiblePages.add(pageNum);
          const record = pages[pageNum - 1];
          if (record) void renderPage(record, docId);
        } else {
          visiblePages.delete(pageNum);
        }
      }
      evictDistantPages();
    },
    {
      root: container,
      rootMargin: '600px 0px',
      threshold: 0.01,
    },
  );
  for (const record of pages) {
    intersectionObserver.observe(record.container);
  }

  resizeObserver = new ResizeObserver(() => {
    if (docId !== activeDocId || zoomMode !== 'fit-width') return;
    if (resizeRaf) cancelAnimationFrame(resizeRaf);
    resizeRaf = requestAnimationFrame(() => {
      resizeRaf = 0;
      if (docId !== activeDocId || zoomMode !== 'fit-width') return;
      const next = computeFitWidthScale(pages[currentPage - 1]?.pageWidthPt ?? defaultPageWidthPt);
      if (Math.abs(next - currentScale) > 0.01) {
        setZoom('fit-width');
      }
    });
  });
  resizeObserver.observe(container);

  sendToHost({
    type: 'loaded',
    docId,
    pageCount: doc.numPages,
    currentPage: 1,
    scale: currentScale,
    zoomMode,
  });

  if (pages[0]) {
    visiblePages.add(1);
    void renderPage(pages[0], docId);
  }
}

container.addEventListener(
  'scroll',
  () => {
    selection?.dock();
    if (scrollRaf) return;
    scrollRaf = requestAnimationFrame(() => {
      scrollRaf = 0;
      updateCurrentPageFromScroll();
    });
  },
  { passive: true },
);

container.addEventListener(
  'wheel',
  (event) => {
    pendingScrollToActiveMatchPage = null;
    if (!(event.ctrlKey || event.metaKey)) return;
    event.preventDefault();
    const factor = event.deltaY < 0 ? 1.12 : 1 / 1.12;
    setZoom('custom', clampScale(currentScale * factor));
  },
  { passive: false },
);

const expectedHostOrigin =
  document.querySelector<HTMLMetaElement>('meta[name="maka-host-origin"]')?.content ?? '';

window.addEventListener('message', (event) => {
  if (window.parent !== window) {
    if (event.source !== window.parent) return;
    if (expectedHostOrigin && event.origin !== expectedHostOrigin) return;
  }
  if (typeof event.data !== 'string') return;
  let parsed: HostToViewerMessage;
  try {
    const raw = JSON.parse(event.data);
    if (!raw || typeof raw !== 'object' || typeof raw.type !== 'string') return;
    parsed = raw as HostToViewerMessage;
  } catch {
    return;
  }
  switch (parsed.type) {
    case 'open':
      void openDocument(parsed.docId, parsed.totalBytes, parsed.initialChunkBase64, parsed.theme);
      break;
    case 'restore':
    case 'pin':
    case 'release':
    case 'finish_selection':
    case 'clear_selection':
      selection?.command(parsed);
      break;
    case 'range_response':
      if (parsed.docId === activeDocId && transport) {
        transport.resolveRange(parsed.requestId, parsed.dataBase64);
      }
      break;
    case 'range_error':
      if (parsed.docId === activeDocId && transport) {
        transport.rejectRange(parsed.requestId, parsed.code, parsed.message);
      }
      break;
    case 'theme':
      applyTheme(parsed.palette);
      break;
    case 'goto_page':
      pendingScrollToActiveMatchPage = null;
      scrollToPage(parsed.page);
      break;
    case 'zoom':
      setZoom(parsed.mode, parsed.scale);
      break;
    case 'search':
      void runSearch(parsed.query);
      break;
    case 'search_navigate':
      navigateSearch(parsed.direction);
      break;
    case 'search_clear':
      void runSearch('');
      break;
    case 'dispose':
      openSeq += 1;
      activeDocId = 0;
      void disposeActiveDocument();
      break;
  }
});

window.addEventListener('pagehide', () => {
  openSeq += 1;
  activeDocId = 0;
  void disposeActiveDocument();
});

sendToHost({ type: 'ready' });
