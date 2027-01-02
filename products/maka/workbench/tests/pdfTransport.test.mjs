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

import assert from 'node:assert/strict';
import test from 'node:test';
import { PdfFindText } from '../app/viewers/pdfFindText.ts';
import {
  base64ToBytes,
  buildWebPdfShellHtml,
  bytesToBase64,
  createPdfRangeBridge,
  formatByteSize,
  isPdfFileName,
  MAX_BRIDGE_REQUEST_BYTES,
  MAX_RANGE_CHUNK_BYTES,
  parsePdfHeaderVersion,
  parseViewerInboundMessage,
  planByteRangeSlices,
} from '../app/viewers/pdfTransport.ts';

test('PDF Find separates lines but not adjacent glyph runs, keeping highlight offsets', () => {
  const page = new PdfFindText();
  page.append('al');
  page.append('pha');
  page.endLine();
  page.append('');
  page.endLine();
  assert.equal(page.append('beta '), 6);
  page.endLine();
  assert.equal(page.append('gamma'), 11);
  page.endLine();
  page.append(' delta');
  assert.equal(page.toString(), 'alpha beta gamma delta');
});

test('PDF Find preserves joins after ideographs, kana and hyphens', () => {
  const page = new PdfFindText();
  for (const run of ['跨', '行', 'カ', 'ナ', 're-', 'use']) {
    page.append(run);
    page.endLine();
  }
  assert.equal(page.toString(), '跨行カナre-use');
});

test('isPdfFileName detects .pdf case-insensitively and ignores non-pdf names', () => {
  assert.equal(isPdfFileName('report.pdf'), true);
  assert.equal(isPdfFileName('QUARTERLY.PDF'), true);
  assert.equal(isPdfFileName('docs/specs/v2.Pdf'), true);
  assert.equal(isPdfFileName('C:\\Docs\\manual.pdf'), true);
  assert.equal(isPdfFileName('report.pdf.txt'), false);
  assert.equal(isPdfFileName('pdf'), false);
  assert.equal(isPdfFileName('notes.md'), false);
});

test('planByteRangeSlices splits oversized requests into <= 256 KiB chunks and handles >64 MiB offsets', () => {
  const totalLarge = 120 * 1024 * 1024;
  const start = 70 * 1024 * 1024 + 123;
  const slices = planByteRangeSlices(start, 600 * 1024, totalLarge);
  assert.deepEqual(slices, [
    { offset: start, limit: MAX_RANGE_CHUNK_BYTES },
    { offset: start + MAX_RANGE_CHUNK_BYTES, limit: MAX_RANGE_CHUNK_BYTES },
    { offset: start + 2 * MAX_RANGE_CHUNK_BYTES, limit: 600 * 1024 - 2 * MAX_RANGE_CHUNK_BYTES },
  ]);

  // Clamps to totalBytes at EOF.
  assert.deepEqual(planByteRangeSlices(900, 500, 1000), [{ offset: 900, limit: 100 }]);

  // Safe integer boundary near Number.MAX_SAFE_INTEGER avoids offset + limit rounding overflow.
  const nearMax = Number.MAX_SAFE_INTEGER;
  assert.deepEqual(planByteRangeSlices(nearMax - 100, 1000, nearMax), [
    { offset: nearMax - 100, limit: 100 },
  ]);

  // Rejects invalid bounds cleanly.
  assert.deepEqual(planByteRangeSlices(-1, 100, 1000), []);
  assert.deepEqual(planByteRangeSlices(0, 0, 1000), []);
  assert.deepEqual(planByteRangeSlices(1000, 10, 1000), []);
  assert.deepEqual(planByteRangeSlices(Number.NaN, 10, 1000), []);
  assert.deepEqual(planByteRangeSlices(0, 10, 0), []);
});

test('base64 round-trip and header version / size formatting helpers', () => {
  const sample = new Uint8Array([0, 1, 2, 127, 128, 254, 255, 37, 80, 68, 70]);
  assert.deepEqual(base64ToBytes(bytesToBase64(sample)), sample);

  // Exercise multi-block base64 encoding (>32 KiB) across chunk boundaries.
  const multiBlock = new Uint8Array(40000);
  for (let i = 0; i < multiBlock.length; i += 1) multiBlock[i] = (i * 31) & 0xff;
  assert.deepEqual(base64ToBytes(bytesToBase64(multiBlock)), multiBlock);

  const pdfHeader = new TextEncoder().encode('%PDF-1.7\n1 0 obj\n');
  assert.equal(parsePdfHeaderVersion(bytesToBase64(pdfHeader)), '1.7');
  assert.equal(parsePdfHeaderVersion(bytesToBase64(new TextEncoder().encode('plain text'))), null);

  assert.equal(formatByteSize(0), '0 B');
  assert.equal(formatByteSize(512), '512 B');
  assert.equal(formatByteSize(64 * 1024), '64.0 KiB');
  assert.equal(formatByteSize(1.5 * 1024 * 1024), '1.50 MiB');
  assert.equal(formatByteSize(2 * 1024 * 1024 * 1024), '2.00 GiB');
});

test('createPdfRangeBridge serves cached prefix without RPC and splits multi-slice ranges cleanly', async () => {
  const payload = new Uint8Array(1000);
  for (let i = 0; i < payload.length; i += 1) {
    payload[i] = i % 251;
  }
  const calls = [];
  const replies = [];
  const bridge = createPdfRangeBridge({
    docId: 7,
    version: 'v1',
    totalBytes: payload.length,
    initialChunkBase64: bytesToBase64(payload.subarray(0, 128)),
    maxChunkBytes: 100,
    readRange: async (offset, limit, expectedVersion) => {
      calls.push({ offset, limit, expectedVersion });
      const slice = payload.subarray(offset, offset + limit);
      return {
        kind: 'ready',
        dataBase64: bytesToBase64(slice),
        offset,
        bytesRead: slice.length,
        totalBytes: payload.length,
        eof: offset + slice.length >= payload.length,
        version: expectedVersion,
        mimeType: 'application/pdf',
      };
    },
    postReply: (reply) => replies.push(reply),
  });

  // 1. Inside cached initial chunk -> zero RPC calls.
  await bridge.handleRangeRequest({
    type: 'range_request',
    docId: 7,
    requestId: 1,
    offset: 16,
    limit: 48,
  });
  assert.equal(calls.length, 0);
  assert.equal(replies.length, 1);
  assert.equal(replies[0].type, 'range_response');
  assert.deepEqual(base64ToBytes(replies[0].dataBase64), payload.subarray(16, 64));

  // 2. Across multiple chunks (250 bytes with 100-byte cap -> 3 RPC calls).
  await bridge.handleRangeRequest({
    type: 'range_request',
    docId: 7,
    requestId: 2,
    offset: 500,
    limit: 250,
  });
  assert.deepEqual(calls, [
    { offset: 500, limit: 100, expectedVersion: 'v1' },
    { offset: 600, limit: 100, expectedVersion: 'v1' },
    { offset: 700, limit: 50, expectedVersion: 'v1' },
  ]);
  assert.equal(replies.length, 2);
  assert.equal(replies[1].type, 'range_response');
  assert.deepEqual(base64ToBytes(replies[1].dataBase64), payload.subarray(500, 750));

  // 3. Stale docId requests are silently ignored.
  await bridge.handleRangeRequest({
    type: 'range_request',
    docId: 99,
    requestId: 3,
    offset: 0,
    limit: 10,
  });
  assert.equal(replies.length, 2);
});

test('createPdfRangeBridge handles version_mismatch by notifying host and disposing further reads', async () => {
  const replies = [];
  const mismatches = [];
  let rpcCount = 0;
  const bridge = createPdfRangeBridge({
    docId: 3,
    version: 'v1',
    totalBytes: 4096,
    initialChunkBase64: '',
    readRange: async () => {
      rpcCount += 1;
      return { kind: 'version_mismatch', currentVersion: 'v2', totalBytes: 8192 };
    },
    postReply: (reply) => replies.push(reply),
    onVersionMismatch: (info) => mismatches.push(info),
  });

  await bridge.handleRangeRequest({
    type: 'range_request',
    docId: 3,
    requestId: 10,
    offset: 1024,
    limit: 512,
  });
  assert.equal(rpcCount, 1);
  assert.equal(bridge.isDisposed(), true);
  assert.deepEqual(mismatches, [{ currentVersion: 'v2', totalBytes: 8192 }]);
  assert.equal(replies.length, 1);
  assert.equal(replies[0].type, 'range_error');
  assert.equal(replies[0].code, 'version_mismatch');

  // Subsequent requests after mismatch are dropped without further RPCs.
  await bridge.handleRangeRequest({
    type: 'range_request',
    docId: 3,
    requestId: 11,
    offset: 2048,
    limit: 512,
  });
  assert.equal(rpcCount, 1);
  assert.equal(replies.length, 1);
});

test('createPdfRangeBridge drops late RPC replies after dispose', async () => {
  const replies = [];
  let resolvePending;
  const bridge = createPdfRangeBridge({
    docId: 5,
    version: 'v1',
    totalBytes: 2048,
    initialChunkBase64: '',
    readRange: () =>
      new Promise((resolve) => {
        resolvePending = resolve;
      }),
    postReply: (reply) => replies.push(reply),
  });

  const pending = bridge.handleRangeRequest({
    type: 'range_request',
    docId: 5,
    requestId: 1,
    offset: 100,
    limit: 50,
  });
  bridge.dispose();
  resolvePending({
    kind: 'ready',
    dataBase64: bytesToBase64(new Uint8Array(50)),
    offset: 100,
    bytesRead: 50,
    totalBytes: 2048,
    eof: false,
    version: 'v1',
    mimeType: 'application/pdf',
  });
  await pending;
  assert.equal(replies.length, 0);
});

test('buildWebPdfShellHtml emits strict offline CSP with zero inline scripts and rejects bad origins', () => {
  const html = buildWebPdfShellHtml('https://maka.local:8443/');
  assert.match(html, /default-src 'none'/);
  assert.match(html, /connect-src 'none'/);
  assert.match(html, /object-src 'none'/);
  assert.equal(html.includes('wasm-unsafe-eval'), false);
  assert.ok(html.includes('https://maka.local:8443/pdf-viewer/pdf.worker.classic.js'));
  assert.ok(html.includes('https://maka.local:8443/pdf-viewer/viewer.js'));
  // Every <script> tag must have a src attribute (no inline script bodies).
  for (const match of html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)) {
    assert.match(match[1], /\bsrc="/);
    assert.equal(match[2].trim(), '');
  }
  assert.ok(html.includes('<meta name="maka-host-origin" content="https://maka.local:8443">'));
  // IPv6 loopback origin is accepted cleanly.
  assert.ok(
    buildWebPdfShellHtml('http://[::1]:8080').includes('http://[::1]:8080/pdf-viewer/viewer.js'),
  );
  // Rejects CSP injection delimiters, credentials, paths, bad ports, and non-HTTP schemes.
  assert.throws(() => buildWebPdfShellHtml('https://maka.local;script-src'));
  assert.throws(() => buildWebPdfShellHtml('https://maka.local,evil.test'));
  assert.throws(() => buildWebPdfShellHtml('https://user:pass@maka.local'));
  assert.throws(() => buildWebPdfShellHtml('https://maka.local/subpath'));
  assert.throws(() => buildWebPdfShellHtml('https://maka.local:99999'));
  assert.throws(() => buildWebPdfShellHtml('javascript:alert(1)'));
  assert.throws(() => buildWebPdfShellHtml('file:///etc/passwd'));
});

test('createPdfRangeBridge rejects oversized single range_request before allocating or calling RPC', async () => {
  const replies = [];
  let rpcCalls = 0;
  const bridge = createPdfRangeBridge({
    docId: 4,
    version: 'v1',
    totalBytes: 1024 * 1024 * 1024,
    initialChunkBase64: '',
    readRange: async () => {
      rpcCalls += 1;
      throw new Error('must not be called');
    },
    postReply: (reply) => replies.push(reply),
  });

  await bridge.handleRangeRequest({
    type: 'range_request',
    docId: 4,
    requestId: 9,
    offset: 0,
    limit: MAX_BRIDGE_REQUEST_BYTES + 1,
  });
  assert.equal(rpcCalls, 0);
  assert.equal(replies.length, 1);
  assert.equal(replies[0].type, 'range_error');
  assert.equal(replies[0].code, 'load_failed');
});

test('parseViewerInboundMessage validates message types, bounds, and enums strictly', () => {
  assert.deepEqual(parseViewerInboundMessage(JSON.stringify({ type: 'ready' })), { type: 'ready' });
  assert.deepEqual(parseViewerInboundMessage(JSON.stringify({ type: 'open_find' })), {
    type: 'open_find',
  });
  assert.deepEqual(
    parseViewerInboundMessage(
      JSON.stringify({
        type: 'loaded',
        docId: 1,
        pageCount: 10,
        currentPage: 2,
        scale: 1.25,
        zoomMode: 'fit-width',
      }),
    ),
    {
      type: 'loaded',
      docId: 1,
      pageCount: 10,
      currentPage: 2,
      scale: 1.25,
      zoomMode: 'fit-width',
    },
  );
  // Reject malformed JSON, out-of-range page, NaN/zero scale, unknown error code, invalid range_request.
  assert.equal(parseViewerInboundMessage('{bad json'), null);
  assert.equal(parseViewerInboundMessage(JSON.stringify({ type: 'unknown' })), null);
  assert.equal(
    parseViewerInboundMessage(
      JSON.stringify({ type: 'page_change', docId: 1, currentPage: 5, pageCount: 3 }),
    ),
    null,
  );
  assert.equal(
    parseViewerInboundMessage(
      JSON.stringify({ type: 'scale_change', docId: 1, scale: 0, zoomMode: 'custom' }),
    ),
    null,
  );
  assert.equal(
    parseViewerInboundMessage(
      JSON.stringify({ type: 'error', docId: 1, code: 'xss', message: 'boom' }),
    ),
    null,
  );
  assert.equal(
    parseViewerInboundMessage(
      JSON.stringify({ type: 'range_request', docId: 1, requestId: 1, offset: -5, limit: 10 }),
    ),
    null,
  );
  const longError = parseViewerInboundMessage(
    JSON.stringify({ type: 'error', docId: 2, code: 'invalid', message: 'x'.repeat(1000) }),
  );
  assert.equal(longError?.type, 'error');
  assert.equal(longError.message.length, 512);
});

test('createPdfRangeBridge bounds concurrency, in-flight byte budget, and queue depth', async () => {
  const replies = [];
  const gates = [];
  let active = 0;
  let maxActive = 0;
  const bridge = createPdfRangeBridge({
    docId: 9,
    version: 'v1',
    totalBytes: 1024 * 1024,
    initialChunkBase64: '',
    maxConcurrent: 2,
    maxInFlightBytes: 150,
    maxQueued: 2,
    readRange: (offset, limit, expectedVersion) => {
      active += 1;
      maxActive = Math.max(maxActive, active);
      return new Promise((resolve) => {
        gates.push(() => {
          active -= 1;
          resolve({
            kind: 'ready',
            dataBase64: bytesToBase64(new Uint8Array(limit)),
            offset,
            bytesRead: limit,
            totalBytes: 1024 * 1024,
            eof: false,
            version: expectedVersion,
            mimeType: 'application/pdf',
          });
        });
      });
    },
    postReply: (reply) => replies.push(reply),
  });

  // 1st request (100 B) starts immediately; 2nd (100 B) queues because 100+100 > maxInFlightBytes (150);
  // 3rd (40 B) also queues (queue depth = 2); 4th overflows maxQueued (2) and fails fast.
  const p1 = bridge.handleRangeRequest({
    type: 'range_request',
    docId: 9,
    requestId: 1,
    offset: 0,
    limit: 100,
  });
  const p2 = bridge.handleRangeRequest({
    type: 'range_request',
    docId: 9,
    requestId: 2,
    offset: 100,
    limit: 100,
  });
  const p3 = bridge.handleRangeRequest({
    type: 'range_request',
    docId: 9,
    requestId: 3,
    offset: 200,
    limit: 40,
  });
  await bridge.handleRangeRequest({
    type: 'range_request',
    docId: 9,
    requestId: 4,
    offset: 240,
    limit: 40,
  });

  assert.equal(maxActive, 1);
  assert.equal(replies.length, 1);
  assert.equal(replies[0].type, 'range_error');
  assert.equal(replies[0].requestId, 4);

  // Release 1st -> both 2nd (100 B) and 3rd (40 B) now fit in 150 B budget & maxConcurrent=2.
  gates.shift()();
  await p1;
  assert.equal(gates.length, 2);
  assert.equal(maxActive, 2);
  gates.shift()();
  gates.shift()();
  await Promise.all([p2, p3]);

  assert.equal(replies.filter((r) => r.type === 'range_response').length, 3);
});

test('PDF selection messages carry one bounded, page-specific excerpt or invalidate the selection', () => {
  const anchor = { left: 0, top: 0.25, right: 1, bottom: 0.5 };
  const selection = { type: 'selection', docId: 5, seq: 8, page: 2, text: '预算 😀', anchor };
  const parse = (overrides) =>
    parseViewerInboundMessage(JSON.stringify({ ...selection, ...overrides }));
  assert.deepEqual(parse({ type: 'selection_start' }), {
    type: 'selection_start',
    docId: 5,
    seq: 8,
  });
  assert.deepEqual(parse({ action: 'send' }), selection);
  assert.deepEqual(parse({ anchor: null }), { ...selection, anchor: null });
  const start = { run: 0, offset: 0, left: '12.5%', top: '32%' };
  const end = { ...start, offset: selection.text.length };
  const range = { start, end };
  assert.deepEqual(parse({ range }), { ...selection, range });
  assert.deepEqual(parse({ range: { start: { ...start, extra: 1 }, end } }), {
    ...selection,
    range,
  });
  const clear = { type: 'clear', docId: 5, seq: 9 };
  assert.deepEqual(parse({ ...clear, cancelPress: 'true' }), clear);
  assert.deepEqual(parse({ ...clear, cancelPress: true }), { ...clear, cancelPress: true });
  assert.deepEqual(parse({ ...clear, cancelPress: false }), { ...clear, cancelPress: false });
  for (const bytes of [3999, 4000, 4001]) {
    const text = '金额😀' + 'x'.repeat(bytes - 10);
    assert.equal(Buffer.byteLength(text), bytes);
    assert.deepEqual(
      parse({ text }),
      bytes > 4000 ? { type: 'clear', docId: 5, seq: 8 } : { ...selection, text },
    );
  }
  for (const invalid of [
    { page: 0 },
    { range: null },
    { range: { start } },
    { range: { start: end, end: start } },
    { range: { start, end: { ...end, offset: -1 } } },
    { range: { start, end: { ...end, run: 1.5 } } },
    { range: { start, end: { ...end, top: '0'.repeat(1024) } } },
    { page: 1.5 },
    { text: '  ' },
    { text: [] },
    { anchor: { ...anchor, left: -0.1 } },
    { anchor: { ...anchor, right: 1.1 } },
    { anchor: { ...anchor, top: 0.5 } },
    { anchor: { ...anchor, bottom: '1' } },
  ])
    assert.deepEqual(parse(invalid), { type: 'clear', docId: 5, seq: 8 });
  for (const type of ['selection_start', 'selection', 'clear', 'blocked', 'dock', 'open_ask']) {
    const event = { type, reason: 'page' };
    for (const invalid of [{ docId: 0 }, { seq: -1 }, { seq: 1.2 }, { seq: 2 ** 53 }]) {
      assert.equal(parse({ ...event, ...invalid }), null);
    }
  }
  assert.equal(parse({ type: 'send' }), null);
  assert.equal(parse({ type: 'pin' }), null);
});
