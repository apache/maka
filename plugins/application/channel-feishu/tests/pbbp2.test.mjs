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
import { loadPluginModule } from './load.mjs';

const pbbp2 = await loadPluginModule('pbbp2.ts');

test('pbbp2 round-trips full Frame with all fields and headers', () => {
  const payload = new TextEncoder().encode(JSON.stringify({ code: 200, ok: true }));
  const input = {
    seqId: 42n,
    logId: 9007199254740999n,
    service: 449087,
    method: pbbp2.FRAME_METHOD_DATA,
    headers: [
      { key: 'type', value: 'event' },
      { key: 'message_id', value: 'om_123456' },
      { key: 'sum', value: '1' },
      { key: 'seq', value: '0' },
      { key: 'biz_rt', value: '12' },
    ],
    payloadEncoding: 'utf-8',
    payloadType: 'json',
    payload,
    logIdNew: 'log-new-abc-123',
  };

  const encoded = pbbp2.encodeFrame(input);
  const decoded = pbbp2.decodeFrame(encoded);

  assert.equal(decoded.seqId, input.seqId);
  assert.equal(decoded.logId, input.logId);
  assert.equal(decoded.service, input.service);
  assert.equal(decoded.method, input.method);
  assert.deepEqual(decoded.headers, input.headers);
  assert.equal(decoded.payloadEncoding, input.payloadEncoding);
  assert.equal(decoded.payloadType, input.payloadType);
  assert.deepEqual(decoded.payload, input.payload);
  assert.equal(decoded.logIdNew, input.logIdNew);
  assert.equal(pbbp2.getHeaderValue(decoded.headers, 'message_id'), 'om_123456');
});

test('pbbp2 preserves full 64-bit unsigned SeqID / LogID and negative int32 service/method', () => {
  const maxU64 = 0xffff_ffff_ffff_ffffn;
  const highBit = (1n << 63n) + 987654321012345n;
  const frame = {
    seqId: maxU64,
    logId: highBit,
    service: -12345,
    method: pbbp2.FRAME_METHOD_CONTROL,
    headers: [{ key: 'type', value: 'ping' }],
  };

  const bytes = pbbp2.encodeFrame(frame);
  const decoded = pbbp2.decodeFrame(bytes);

  assert.equal(decoded.seqId, maxU64);
  assert.equal(decoded.logId, highBit);
  assert.equal(decoded.service, -12345);
  assert.equal(decoded.method, 0);
  assert.deepEqual(decoded.headers, [{ key: 'type', value: 'ping' }]);
});

test('pbbp2 skips unknown fields across varint, 64-bit, length-delimited, and 32-bit wire types', () => {
  const base = pbbp2.encodeFrame({
    seqId: 7n,
    logId: 8n,
    service: 99,
    method: 1,
    headers: [{ key: 'type', value: 'event' }],
  });
  // Unknown field 15 (varint = 1), field 16 (2-byte varint tag, 64-bit fixed = 8 bytes),
  // field 17 (2-byte varint tag, len-delimited = 2 bytes), field 18 (2-byte varint tag, 32-bit fixed = 4 bytes)
  const extra = new Uint8Array([
    (15 << 3) | 0,
    1,
    0x81,
    0x01,
    1,
    2,
    3,
    4,
    5,
    6,
    7,
    8,
    0x8a,
    0x01,
    2,
    0xaa,
    0xbb,
    0x95,
    0x01,
    1,
    2,
    3,
    4,
  ]);
  const combined = new Uint8Array(base.length + extra.length);
  combined.set(base, 0);
  combined.set(extra, base.length);

  const decoded = pbbp2.decodeFrame(combined);
  assert.equal(decoded.seqId, 7n);
  assert.equal(decoded.service, 99);
});

test('pbbp2 rejects malformed, truncated, overlong varint, bad wire type, and oversized frames', () => {
  // Truncated varint (continuation bit set at EOF)
  assert.throws(() => pbbp2.decodeFrame(new Uint8Array([0x08, 0x80])), pbbp2.Pbbp2DecodeError);

  // Overlong 11-byte varint
  assert.throws(
    () =>
      pbbp2.decodeFrame(
        new Uint8Array([0x08, 0x81, 0x81, 0x81, 0x81, 0x81, 0x81, 0x81, 0x81, 0x81, 0x81, 0x01]),
      ),
    pbbp2.Pbbp2DecodeError,
  );

  // 10th varint byte > 0x01 (exceeds 64-bit uint64)
  assert.throws(
    () =>
      pbbp2.decodeFrame(
        new Uint8Array([0x08, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02]),
      ),
    pbbp2.Pbbp2DecodeError,
  );

  // Length-delimited payload declaring more bytes than remain
  assert.throws(
    () => pbbp2.decodeFrame(new Uint8Array([0x42, 0x20, 0x01, 0x02])),
    pbbp2.Pbbp2DecodeError,
  );

  // Truncated 64-bit unknown field (field 12, wire type 1)
  assert.throws(
    () => pbbp2.decodeFrame(new Uint8Array([(12 << 3) | 1, 1, 2, 3])),
    pbbp2.Pbbp2DecodeError,
  );

  // Invalid wire type 3 (deprecated start group) and 6
  assert.throws(() => pbbp2.decodeFrame(new Uint8Array([(15 << 3) | 3])), pbbp2.Pbbp2DecodeError);
  assert.throws(() => pbbp2.decodeFrame(new Uint8Array([(15 << 3) | 6])), pbbp2.Pbbp2DecodeError);

  // Field number 0
  assert.throws(() => pbbp2.decodeFrame(new Uint8Array([0x00, 0x01])), pbbp2.Pbbp2DecodeError);

  // Wire-type mismatch on known field (SeqID field 1 with wire type 2)
  assert.throws(
    () => pbbp2.decodeFrame(new Uint8Array([(1 << 3) | 2, 0x01, 0x41])),
    pbbp2.Pbbp2DecodeError,
  );

  // Invalid UTF-8 in payload_type (field 7)
  assert.throws(
    () => pbbp2.decodeFrame(new Uint8Array([(7 << 3) | 2, 0x02, 0xff, 0xfe])),
    pbbp2.Pbbp2DecodeError,
  );

  // Exceeds maxBytes
  const valid = pbbp2.encodeFrame({
    seqId: 1n,
    logId: 0n,
    service: 1,
    method: 0,
    headers: [{ key: 'type', value: 'ping' }],
  });
  assert.throws(() => pbbp2.decodeFrame(valid, { maxBytes: 4 }), pbbp2.Pbbp2DecodeError);

  // Exceeds maxHeaders
  const multiHeader = pbbp2.encodeFrame({
    seqId: 1n,
    logId: 0n,
    service: 1,
    method: 0,
    headers: [
      { key: 'a', value: '1' },
      { key: 'b', value: '2' },
    ],
  });
  assert.throws(() => pbbp2.decodeFrame(multiHeader, { maxHeaders: 1 }), pbbp2.Pbbp2DecodeError);
});

test('pure-TS base64 round-trips arbitrary byte lengths and rejects corrupted base64', () => {
  for (const len of [0, 1, 2, 3, 4, 5, 31, 64, 257]) {
    const raw = new Uint8Array(len);
    for (let i = 0; i < len; i += 1) raw[i] = (i * 73 + 19) & 0xff;
    const b64 = pbbp2.bytesToBase64(raw);
    assert.equal(b64, Buffer.from(raw).toString('base64'));
    assert.deepEqual(pbbp2.base64ToBytes(b64), raw);
  }
  assert.throws(() => pbbp2.base64ToBytes('abc'), pbbp2.Pbbp2DecodeError);
  assert.throws(() => pbbp2.base64ToBytes('@@@@'), pbbp2.Pbbp2DecodeError);
});

test('pbbp2 encodeHeader always emits proto2 required key and value fields even when empty', () => {
  const bytes = pbbp2.encodeFrame({
    seqId: 1n,
    logId: 0n,
    service: 1,
    method: 0,
    headers: [{ key: '', value: '' }],
  });
  // Header payload must be [0x0a, 0x00, 0x12, 0x00] (field 1 len 0, field 2 len 0) prefixed by tag 0x2a, len 0x04
  const idx = bytes.indexOf(0x2a);
  assert.ok(idx >= 0);
  assert.deepEqual([...bytes.slice(idx, idx + 6)], [0x2a, 0x04, 0x0a, 0x00, 0x12, 0x00]);
  const decoded = pbbp2.decodeFrame(bytes);
  assert.deepEqual(decoded.headers, [{ key: '', value: '' }]);
});
