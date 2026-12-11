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
import {
  base64ToBytes,
  buildWebPdfShellHtml,
  bytesToBase64,
  createPdfRangeBridge,
  formatByteSize,
  isPdfFileName,
  MAX_RANGE_CHUNK_BYTES,
  parsePdfHeaderVersion,
  planByteRangeSlices,
} from '../app/viewers/pdfTransport.ts';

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
  assert.ok(html.includes('https://maka.local:8443/pdf-viewer/pdf.worker.classic.js'));
  assert.ok(html.includes('https://maka.local:8443/pdf-viewer/viewer.js'));
  // Every <script> tag must have a src attribute (no inline script bodies).
  for (const match of html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)) {
    assert.match(match[1], /\bsrc="/);
    assert.equal(match[2].trim(), '');
  }
  assert.throws(() => buildWebPdfShellHtml('javascript:alert(1)'));
  assert.throws(() => buildWebPdfShellHtml('file:///etc/passwd'));
});
