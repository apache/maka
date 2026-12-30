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

import { validExcerpt } from '../stageFileQuote.ts';

// Matches MAX_RANGE_BYTES in plugins/workspace/workspace-files/engine/src/files/range.rs.
export const MAX_RANGE_CHUNK_BYTES = 256 * 1024;
export const PDF_INITIAL_PROBE_BYTES = 64 * 1024;
// Bound per-request size, concurrent RPCs, and buffered bytes so an untrusted WebView cannot OOM Host.
export const MAX_BRIDGE_REQUEST_BYTES = 4 * 1024 * 1024;
export const MAX_CONCURRENT_RANGE_REQUESTS = 4;
export const MAX_INFLIGHT_BRIDGE_BYTES = 4 * 1024 * 1024;
export const MAX_QUEUED_RANGE_REQUESTS = 64;
export const MAX_SAFE_OFFSET = Number.MAX_SAFE_INTEGER;
const MAX_VIEWER_MESSAGE_CHARS = 512;

export type ByteRangeSlice = {
  offset: number;
  limit: number;
};

export type PdfRangeReadResult =
  | {
      kind: 'ready';
      dataBase64: string;
      offset: number;
      bytesRead: number;
      totalBytes: number;
      eof: boolean;
      version: string;
      mimeType: string;
    }
  | {
      kind: 'version_mismatch';
      currentVersion: string;
      totalBytes: number;
    }
  | { kind: 'absent' }
  | { kind: 'unsupported'; fileKind: string };

export type PdfRangeReader = (
  offset: number,
  limit: number,
  expectedVersion: string,
) => Promise<PdfRangeReadResult>;

export type PdfRangeRequestMessage = {
  type: 'range_request';
  docId: number;
  requestId: number;
  offset: number;
  limit: number;
};

export type PdfRangeReplyMessage =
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
    };

export type PdfZoomMode = 'fit-width' | 'custom';

export type PdfViewerErrorCode = 'password' | 'invalid' | 'version_mismatch' | 'load_failed';

export type PdfAnchor = { left: number; top: number; right: number; bottom: number };

export type PdfEndpoint = { run: number; offset: number; left: string; top: string };
export type PdfTextRange = { start: PdfEndpoint; end: PdfEndpoint };

export type PdfSelection = {
  type: 'selection';
  docId: number;
  seq: number;
  page: number;
  text: string;
  anchor: PdfAnchor | null;
  range?: PdfTextRange;
};

export type PdfSelectionEvent =
  | PdfSelection
  | { type: 'selection_start' | 'dock' | 'open_ask'; docId: number; seq: number }
  | { type: 'clear'; docId: number; seq: number; cancelPress?: boolean }
  | { type: 'blocked'; docId: number; seq: number; reason: 'page' | 'size' };

export type PdfSelectionCommand =
  | { type: 'pin' | 'release' | 'clear_selection' | 'finish_selection'; docId: number; seq: number }
  | { type: 'restore'; docId: number; seq: 0; page: number; text: string; range: PdfTextRange };

function parseEndpoint(value: unknown): PdfEndpoint | null {
  if (!value || typeof value !== 'object') return null;
  const { run, offset, left, top } = value as PdfEndpoint;
  if (
    !isNonNegativeSafeInt(run) ||
    !isNonNegativeSafeInt(offset) ||
    typeof left !== 'string' ||
    left.length > 64 ||
    typeof top !== 'string' ||
    top.length > 64
  )
    return null;
  return { run, offset, left, top };
}

function parseTextRange(value: unknown): PdfTextRange | null {
  if (!value || typeof value !== 'object') return null;
  const start = parseEndpoint((value as PdfTextRange).start);
  const end = parseEndpoint((value as PdfTextRange).end);
  if (
    !start ||
    !end ||
    start.run > end.run ||
    (start.run === end.run && start.offset >= end.offset)
  )
    return null;
  return { start, end };
}

function validAnchor(value: unknown): value is PdfAnchor {
  if (!value || typeof value !== 'object') return false;
  const { left, top, right, bottom } = value as PdfAnchor;
  return (
    [left, top, right, bottom].every((n) => Number.isFinite(n) && n >= 0 && n <= 1) &&
    left < right &&
    top < bottom
  );
}

export type ViewerInboundMessage =
  | PdfSelectionEvent
  | { type: 'ready' }
  | { type: 'open_find' }
  | {
      type: 'loaded';
      docId: number;
      pageCount: number;
      currentPage: number;
      scale: number;
      zoomMode: PdfZoomMode;
    }
  | { type: 'page_change'; docId: number; currentPage: number; pageCount: number }
  | { type: 'scale_change'; docId: number; scale: number; zoomMode: PdfZoomMode }
  | {
      type: 'search_state';
      docId: number;
      query: string;
      matchIndex: number;
      matchCount: number;
      searching: boolean;
    }
  | PdfRangeRequestMessage
  | {
      type: 'error';
      docId: number;
      code: PdfViewerErrorCode;
      message: string;
    };

function isNonNegativeSafeInt(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

function isPositiveSafeInt(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 1;
}

function isZoomMode(value: unknown): value is PdfZoomMode {
  return value === 'fit-width' || value === 'custom';
}

function isViewerErrorCode(value: unknown): value is PdfViewerErrorCode {
  return (
    value === 'password' ||
    value === 'invalid' ||
    value === 'version_mismatch' ||
    value === 'load_failed'
  );
}

function isBoundedScale(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value) && value > 0 && value <= 10;
}

export function parseViewerInboundMessage(raw: string): ViewerInboundMessage | null {
  if (typeof raw !== 'string') return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return null;
  const msg = parsed as Record<string, unknown>;
  switch (msg.type) {
    case 'ready':
      return { type: 'ready' };
    case 'open_find':
      return { type: 'open_find' };
    case 'selection_start':
    case 'selection':
    case 'blocked':
    case 'clear':
    case 'dock':
    case 'open_ask': {
      const { docId, seq, type } = msg;
      if (!isPositiveSafeInt(docId) || !isPositiveSafeInt(seq)) return null;
      if (type === 'selection') {
        const { page, text, anchor } = msg;
        if (
          !isPositiveSafeInt(page) ||
          typeof text !== 'string' ||
          !validExcerpt(text) ||
          (anchor !== null && !validAnchor(anchor))
        )
          return { type: 'clear', docId, seq };
        const selection = { type, docId, seq, page, text, anchor } as const;
        if (msg.range === undefined) return selection;
        const range = parseTextRange(msg.range);
        return range ? { ...selection, range } : { type: 'clear', docId, seq };
      }
      if (type === 'blocked') {
        const { reason } = msg;
        if (reason !== 'page' && reason !== 'size') return null;
        return { type, docId, seq, reason };
      }
      if (type === 'clear' && typeof msg.cancelPress === 'boolean')
        return { type, docId, seq, cancelPress: msg.cancelPress };
      return { type, docId, seq };
    }
    case 'range_request':
      if (
        !isPositiveSafeInt(msg.docId) ||
        !isPositiveSafeInt(msg.requestId) ||
        !isNonNegativeSafeInt(msg.offset) ||
        !isNonNegativeSafeInt(msg.limit)
      ) {
        return null;
      }
      return {
        type: 'range_request',
        docId: msg.docId,
        requestId: msg.requestId,
        offset: msg.offset,
        limit: msg.limit,
      };
    case 'loaded':
      if (
        !isPositiveSafeInt(msg.docId) ||
        !isPositiveSafeInt(msg.pageCount) ||
        !isPositiveSafeInt(msg.currentPage) ||
        msg.currentPage > msg.pageCount ||
        !isBoundedScale(msg.scale) ||
        !isZoomMode(msg.zoomMode)
      ) {
        return null;
      }
      return {
        type: 'loaded',
        docId: msg.docId,
        pageCount: msg.pageCount,
        currentPage: msg.currentPage,
        scale: msg.scale,
        zoomMode: msg.zoomMode,
      };
    case 'page_change':
      if (
        !isPositiveSafeInt(msg.docId) ||
        !isPositiveSafeInt(msg.pageCount) ||
        !isPositiveSafeInt(msg.currentPage) ||
        msg.currentPage > msg.pageCount
      ) {
        return null;
      }
      return {
        type: 'page_change',
        docId: msg.docId,
        currentPage: msg.currentPage,
        pageCount: msg.pageCount,
      };
    case 'scale_change':
      if (
        !isPositiveSafeInt(msg.docId) ||
        !isBoundedScale(msg.scale) ||
        !isZoomMode(msg.zoomMode)
      ) {
        return null;
      }
      return {
        type: 'scale_change',
        docId: msg.docId,
        scale: msg.scale,
        zoomMode: msg.zoomMode,
      };
    case 'search_state':
      if (
        !isPositiveSafeInt(msg.docId) ||
        typeof msg.query !== 'string' ||
        msg.query.length > MAX_VIEWER_MESSAGE_CHARS ||
        !isNonNegativeSafeInt(msg.matchIndex) ||
        !isNonNegativeSafeInt(msg.matchCount) ||
        msg.matchIndex > msg.matchCount ||
        typeof msg.searching !== 'boolean'
      ) {
        return null;
      }
      return {
        type: 'search_state',
        docId: msg.docId,
        query: msg.query,
        matchIndex: msg.matchIndex,
        matchCount: msg.matchCount,
        searching: msg.searching,
      };
    case 'error':
      if (
        !isPositiveSafeInt(msg.docId) ||
        !isViewerErrorCode(msg.code) ||
        typeof msg.message !== 'string'
      ) {
        return null;
      }
      return {
        type: 'error',
        docId: msg.docId,
        code: msg.code,
        message: msg.message.slice(0, MAX_VIEWER_MESSAGE_CHARS),
      };
    default:
      return null;
  }
}

export function isPdfFileName(name: string): boolean {
  const leaf = name.split(/[\\/]/).pop() ?? name;
  return /\.pdf$/i.test(leaf);
}

const B64_ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
const B64_CODES = new Uint8Array(B64_ALPHABET.length);
const B64_LOOKUP = new Int16Array(128).fill(-1);
for (let i = 0; i < B64_ALPHABET.length; i += 1) {
  const code = B64_ALPHABET.charCodeAt(i);
  B64_CODES[i] = code;
  B64_LOOKUP[code] = i;
}

export function base64ToBytes(base64: string): Uint8Array {
  const cleaned = base64.replace(/[\r\n\s]+/g, '');
  if (!cleaned) return new Uint8Array(0);
  const len = cleaned.length;
  let padding = 0;
  if (cleaned.endsWith('==')) padding = 2;
  else if (cleaned.endsWith('=')) padding = 1;
  const outLen = Math.max(0, Math.floor((len * 3) / 4) - padding);
  const out = new Uint8Array(outLen);
  let outIdx = 0;
  for (let i = 0; i < len; i += 4) {
    const c0 = cleaned.charCodeAt(i);
    const c1 = i + 1 < len ? cleaned.charCodeAt(i + 1) : 61;
    const c2 = i + 2 < len ? cleaned.charCodeAt(i + 2) : 61;
    const c3 = i + 3 < len ? cleaned.charCodeAt(i + 3) : 61;
    const v0 = c0 < 128 ? B64_LOOKUP[c0] : -1;
    const v1 = c1 < 128 ? B64_LOOKUP[c1] : -1;
    const v2 = c2 === 61 ? 0 : c2 < 128 ? B64_LOOKUP[c2] : -1;
    const v3 = c3 === 61 ? 0 : c3 < 128 ? B64_LOOKUP[c3] : -1;
    if (v0 < 0 || v1 < 0 || v2 < 0 || v3 < 0) {
      throw new Error('Invalid base64 payload');
    }
    const triple = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
    if (outIdx < outLen) out[outIdx++] = (triple >>> 16) & 0xff;
    if (outIdx < outLen) out[outIdx++] = (triple >>> 8) & 0xff;
    if (outIdx < outLen) out[outIdx++] = triple & 0xff;
  }
  return out;
}

export function bytesToBase64(bytes: Uint8Array): string {
  const len = bytes.byteLength;
  if (len === 0) return '';
  // Process in 3 KiB blocks (4096 chars per fromCharCode call) to avoid per-triple string churn
  // while staying well below call-argument limits across JS engines.
  const blockBytes = 3072;
  const parts: string[] = [];
  const codes = new Array<number>(Math.ceil(Math.min(len, blockBytes) / 3) * 4);
  for (let start = 0; start < len; start += blockBytes) {
    const end = Math.min(len, start + blockBytes);
    let c = 0;
    for (let i = start; i < end; i += 3) {
      const b0 = bytes[i];
      const has1 = i + 1 < end;
      const has2 = i + 2 < end;
      const b1 = has1 ? bytes[i + 1] : 0;
      const b2 = has2 ? bytes[i + 2] : 0;
      const triple = (b0 << 16) | (b1 << 8) | b2;
      codes[c++] = B64_CODES[(triple >>> 18) & 0x3f];
      codes[c++] = B64_CODES[(triple >>> 12) & 0x3f];
      codes[c++] = has1 ? B64_CODES[(triple >>> 6) & 0x3f] : 61;
      codes[c++] = has2 ? B64_CODES[triple & 0x3f] : 61;
    }
    const slice = c === codes.length ? codes : codes.slice(0, c);
    parts.push(String.fromCharCode(...slice));
  }
  return parts.length === 1 ? parts[0] : parts.join('');
}

export function parsePdfHeaderVersion(initialBase64: string): string | null {
  if (!initialBase64) return null;
  let bytes: Uint8Array;
  try {
    bytes = base64ToBytes(initialBase64.slice(0, 1400));
  } catch {
    return null;
  }
  const limit = Math.min(bytes.byteLength, 1024);
  let header = '';
  for (let i = 0; i < limit; i += 1) {
    const code = bytes[i];
    header += code >= 0x20 && code <= 0x7e ? String.fromCharCode(code) : ' ';
  }
  const match = /%PDF-(\d+\.\d+)/.exec(header);
  return match ? match[1] : null;
}

export function formatByteSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  if (bytes < 1024) return `${Math.floor(bytes)} B`;
  const units = ['KiB', 'MiB', 'GiB', 'TiB'] as const;
  let value = bytes / 1024;
  let unitIdx = 0;
  while (value >= 1024 && unitIdx < units.length - 1) {
    value /= 1024;
    unitIdx += 1;
  }
  const digits = value >= 100 ? 0 : value >= 10 ? 1 : 2;
  return `${value.toFixed(digits)} ${units[unitIdx]}`;
}

export function planByteRangeSlices(
  offset: number,
  limit: number,
  totalBytes: number,
  maxChunkBytes: number = MAX_RANGE_CHUNK_BYTES,
): ByteRangeSlice[] {
  if (
    !Number.isSafeInteger(offset) ||
    !Number.isSafeInteger(limit) ||
    !Number.isSafeInteger(totalBytes) ||
    !Number.isSafeInteger(maxChunkBytes) ||
    offset < 0 ||
    limit <= 0 ||
    totalBytes <= 0 ||
    maxChunkBytes <= 0 ||
    offset >= totalBytes
  ) {
    return [];
  }
  const clampedLimit = Math.min(limit, totalBytes - offset);
  const end = offset + clampedLimit;
  const slices: ByteRangeSlice[] = [];
  let cursor = offset;
  while (cursor < end) {
    const chunk = Math.min(maxChunkBytes, end - cursor);
    slices.push({ offset: cursor, limit: chunk });
    cursor += chunk;
  }
  return slices;
}

const STRICT_HTTP_ORIGIN_RE =
  /^https?:\/\/(?:\[[0-9a-f:]+\]|[a-z0-9-]+(?:\.[a-z0-9-]+)*)(?::(\d{1,5}))?$/i;

function normalizeStrictHttpOrigin(origin: string): string {
  const trimmed = origin.trim().replace(/\/+$/, '');
  const match = STRICT_HTTP_ORIGIN_RE.exec(trimmed);
  if (!match) {
    throw new Error('Invalid PDF viewer asset origin');
  }
  if (match[1] !== undefined) {
    const port = Number(match[1]);
    if (!Number.isInteger(port) || port < 1 || port > 65535) {
      throw new Error('Invalid PDF viewer asset origin');
    }
  }
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    throw new Error('Invalid PDF viewer asset origin');
  }
  if ((parsed.protocol !== 'http:' && parsed.protocol !== 'https:') || parsed.origin !== trimmed) {
    throw new Error('Invalid PDF viewer asset origin');
  }
  return parsed.origin;
}

export function buildWebPdfShellHtml(origin: string): string {
  const safeOrigin = normalizeStrictHttpOrigin(origin);
  const csp = `default-src 'none'; script-src 'self' ${safeOrigin}; style-src 'self' ${safeOrigin} 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none';`;
  return [
    '<!doctype html>',
    '<html lang="en">',
    '<head>',
    '  <meta charset="utf-8">',
    '  <meta name="viewport" content="width=device-width, initial-scale=1">',
    `  <meta http-equiv="Content-Security-Policy" content="${csp}">`,
    `  <meta name="maka-host-origin" content="${safeOrigin}">`,
    `  <link rel="stylesheet" href="${safeOrigin}/pdf-viewer/viewer.css">`,
    '</head>',
    '<body>',
    '  <div id="viewer-container"><div id="pages"></div></div>',
    `  <script src="${safeOrigin}/pdf-viewer/pdf.worker.classic.js"></script>`,
    `  <script src="${safeOrigin}/pdf-viewer/viewer.js"></script>`,
    '</body>',
    '</html>',
  ].join('\n');
}

export type PdfRangeBridge = {
  handleRangeRequest(request: PdfRangeRequestMessage): Promise<void>;
  dispose(): void;
  isDisposed(): boolean;
};

export function createPdfRangeBridge(options: {
  docId: number;
  version: string;
  totalBytes: number;
  initialChunkBase64: string;
  readRange: PdfRangeReader;
  postReply: (reply: PdfRangeReplyMessage) => void;
  onVersionMismatch?: (info: { currentVersion: string; totalBytes: number }) => void;
  maxChunkBytes?: number;
  maxRequestBytes?: number;
  maxConcurrent?: number;
  maxInFlightBytes?: number;
  maxQueued?: number;
}): PdfRangeBridge {
  const {
    docId,
    version,
    totalBytes,
    readRange,
    postReply,
    onVersionMismatch,
    maxChunkBytes = MAX_RANGE_CHUNK_BYTES,
    maxRequestBytes = MAX_BRIDGE_REQUEST_BYTES,
    maxConcurrent = MAX_CONCURRENT_RANGE_REQUESTS,
    maxInFlightBytes = MAX_INFLIGHT_BRIDGE_BYTES,
    maxQueued = MAX_QUEUED_RANGE_REQUESTS,
  } = options;
  let disposed = false;
  let inFlightCount = 0;
  let inFlightBytes = 0;
  const queue: Array<{
    request: PdfRangeRequestMessage;
    slices: ByteRangeSlice[];
    expectedTotal: number;
    resolve: () => void;
  }> = [];
  let initialBytes: Uint8Array | null = null;
  try {
    initialBytes = options.initialChunkBase64 ? base64ToBytes(options.initialChunkBase64) : null;
  } catch {
    initialBytes = null;
  }

  const send = (reply: PdfRangeReplyMessage) => {
    if (disposed) return;
    postReply(reply);
  };

  const clearQueue = () => {
    while (queue.length > 0) {
      queue.shift()?.resolve();
    }
  };

  const executeRequest = async (
    request: PdfRangeRequestMessage,
    slices: ByteRangeSlice[],
    expectedTotal: number,
  ): Promise<void> => {
    const assembled = slices.length === 1 ? null : new Uint8Array(expectedTotal);
    let written = 0;

    for (const slice of slices) {
      if (disposed) return;
      let result: PdfRangeReadResult;
      try {
        result = await readRange(slice.offset, slice.limit, version);
      } catch (reason) {
        if (disposed) return;
        const message =
          reason instanceof Error && reason.message
            ? reason.message
            : 'Could not read PDF byte range.';
        send({
          type: 'range_error',
          docId,
          requestId: request.requestId,
          code: 'load_failed',
          message,
        });
        return;
      }
      if (disposed) return;

      if (result.kind === 'version_mismatch') {
        disposed = true;
        clearQueue();
        postReply({
          type: 'range_error',
          docId,
          requestId: request.requestId,
          code: 'version_mismatch',
          message: 'This PDF changed on disk while loading.',
        });
        onVersionMismatch?.({
          currentVersion: result.currentVersion,
          totalBytes: result.totalBytes,
        });
        return;
      }

      if (result.kind === 'absent') {
        send({
          type: 'range_error',
          docId,
          requestId: request.requestId,
          code: 'absent',
          message: 'This file no longer exists.',
        });
        return;
      }

      if (result.kind === 'unsupported') {
        send({
          type: 'range_error',
          docId,
          requestId: request.requestId,
          code: 'unsupported',
          message: 'This file cannot be previewed.',
        });
        return;
      }

      let chunkBytes: Uint8Array;
      try {
        chunkBytes = base64ToBytes(result.dataBase64);
      } catch {
        send({
          type: 'range_error',
          docId,
          requestId: request.requestId,
          code: 'load_failed',
          message: 'Received invalid binary chunk.',
        });
        return;
      }

      if (result.offset !== slice.offset || chunkBytes.byteLength !== result.bytesRead) {
        send({
          type: 'range_error',
          docId,
          requestId: request.requestId,
          code: 'load_failed',
          message: 'PDF byte range response metadata mismatch.',
        });
        return;
      }

      if (!assembled) {
        const dataBase64 =
          chunkBytes.byteLength <= expectedTotal
            ? result.dataBase64
            : bytesToBase64(chunkBytes.subarray(0, expectedTotal));
        send({
          type: 'range_response',
          docId,
          requestId: request.requestId,
          dataBase64,
        });
        return;
      }

      const copyLen = Math.min(chunkBytes.byteLength, expectedTotal - written);
      assembled.set(chunkBytes.subarray(0, copyLen), written);
      written += copyLen;
      if (result.eof || chunkBytes.byteLength < slice.limit) {
        break;
      }
    }

    if (disposed || !assembled) return;
    const finalSlice = written === expectedTotal ? assembled : assembled.subarray(0, written);
    send({
      type: 'range_response',
      docId,
      requestId: request.requestId,
      dataBase64: bytesToBase64(finalSlice),
    });
  };

  const pumpQueue = () => {
    if (disposed) {
      clearQueue();
      return;
    }
    while (queue.length > 0 && inFlightCount < maxConcurrent) {
      const next = queue[0];
      if (inFlightCount > 0 && inFlightBytes + next.expectedTotal > maxInFlightBytes) {
        break;
      }
      queue.shift();
      inFlightCount += 1;
      inFlightBytes += next.expectedTotal;
      void executeRequest(next.request, next.slices, next.expectedTotal).finally(() => {
        inFlightCount -= 1;
        inFlightBytes -= next.expectedTotal;
        next.resolve();
        pumpQueue();
      });
    }
  };

  return {
    handleRangeRequest(request) {
      if (disposed || request.docId !== docId) return Promise.resolve();
      if (
        !isNonNegativeSafeInt(request.offset) ||
        !isNonNegativeSafeInt(request.limit) ||
        request.limit > maxRequestBytes
      ) {
        send({
          type: 'range_error',
          docId,
          requestId: request.requestId,
          code: 'load_failed',
          message: 'PDF byte range request exceeds maximum size.',
        });
        return Promise.resolve();
      }
      const slices = planByteRangeSlices(request.offset, request.limit, totalBytes, maxChunkBytes);
      if (slices.length === 0) {
        send({
          type: 'range_response',
          docId,
          requestId: request.requestId,
          dataBase64: '',
        });
        return Promise.resolve();
      }

      const endOffset = slices[slices.length - 1].offset + slices[slices.length - 1].limit;
      if (initialBytes && endOffset <= initialBytes.byteLength) {
        const sub = initialBytes.subarray(request.offset, endOffset);
        send({
          type: 'range_response',
          docId,
          requestId: request.requestId,
          dataBase64: bytesToBase64(sub),
        });
        return Promise.resolve();
      }

      if (queue.length >= maxQueued) {
        send({
          type: 'range_error',
          docId,
          requestId: request.requestId,
          code: 'load_failed',
          message: 'Too many concurrent PDF range requests.',
        });
        return Promise.resolve();
      }

      const expectedTotal = endOffset - request.offset;
      return new Promise<void>((resolve) => {
        queue.push({ request, slices, expectedTotal, resolve });
        pumpQueue();
      });
    },

    dispose() {
      disposed = true;
      initialBytes = null;
      clearQueue();
    },

    isDisposed() {
      return disposed;
    },
  };
}
