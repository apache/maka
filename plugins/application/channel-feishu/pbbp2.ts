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

/** Zero-dependency Protobuf wire codec for Feishu / Lark proto2 `pbbp2.Frame`. */

export const FRAME_METHOD_CONTROL = 0 as const;
export const FRAME_METHOD_DATA = 1 as const;
export const DEFAULT_MAX_FRAME_BYTES = 16 * 1024 * 1024;
export const DEFAULT_MAX_HEADERS = 256;

const MAX_U64 = 0xffff_ffff_ffff_ffffn;
const enc = new TextEncoder();
const dec = new TextDecoder('utf-8', { fatal: true });

export interface Pbbp2Header {
  key: string;
  value: string;
}

export interface Pbbp2Frame {
  seqId: bigint;
  logId: bigint;
  service: number;
  method: number;
  headers: Pbbp2Header[];
  payloadEncoding?: string;
  payloadType?: string;
  payload?: Uint8Array;
  logIdNew?: string;
}

export interface Pbbp2DecodeOptions {
  maxBytes?: number;
  maxHeaders?: number;
}

export class Pbbp2DecodeError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'Pbbp2DecodeError';
  }
}

export class Pbbp2EncodeError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'Pbbp2EncodeError';
  }
}

export const getHeaderValue = (headers: readonly Pbbp2Header[], key: string): string | undefined =>
  headers.find((h) => h.key === key)?.value;

export function withHeaderValue(
  headers: readonly Pbbp2Header[],
  key: string,
  value: string,
): Pbbp2Header[] {
  return [...headers.filter((h) => h.key !== key).map((h) => ({ ...h })), { key, value }];
}

function writeVarint(out: number[], v: bigint): void {
  if (v < 0n || v > MAX_U64) throw new Pbbp2EncodeError('uint64 out of range');
  while (v >= 0x80n) {
    out.push(Number((v & 0x7fn) | 0x80n));
    v >>= 7n;
  }
  out.push(Number(v));
}

function writeFieldBytes(chunks: Uint8Array[], field: number, bytes: Uint8Array): void {
  const hdr: number[] = [];
  writeVarint(hdr, BigInt((field << 3) | 2));
  writeVarint(hdr, BigInt(bytes.byteLength));
  chunks.push(Uint8Array.from(hdr), bytes);
}

function concat(chunks: readonly Uint8Array[]): Uint8Array {
  const out = new Uint8Array(chunks.reduce((n, c) => n + c.byteLength, 0));
  let off = 0;
  for (const c of chunks) {
    out.set(c, off);
    off += c.byteLength;
  }
  return out;
}

function encodeInt32(out: number[], field: number, v: number): void {
  if (!Number.isInteger(v) || v < -2_147_483_648 || v > 2_147_483_647) {
    throw new Pbbp2EncodeError('int32 out of range');
  }
  writeVarint(out, BigInt(field << 3));
  writeVarint(out, BigInt.asUintN(64, BigInt(v)));
}

export function encodeFrame(frame: Pbbp2Frame): Uint8Array {
  const head: number[] = [];
  for (const [f, v] of [
    [1, frame.seqId],
    [2, frame.logId],
  ] as const) {
    if (typeof v !== 'bigint') throw new Pbbp2EncodeError('uint64 must be bigint');
    writeVarint(head, BigInt(f << 3));
    writeVarint(head, v);
  }
  encodeInt32(head, 3, frame.service);
  encodeInt32(head, 4, frame.method);

  const chunks: Uint8Array[] = [Uint8Array.from(head)];
  for (const h of frame.headers) {
    // proto2 Header requires both key(1) and value(2) even when empty.
    const hc: Uint8Array[] = [];
    writeFieldBytes(hc, 1, enc.encode(h.key));
    writeFieldBytes(hc, 2, enc.encode(h.value));
    writeFieldBytes(chunks, 5, concat(hc));
  }
  if (frame.payloadEncoding) writeFieldBytes(chunks, 6, enc.encode(frame.payloadEncoding));
  if (frame.payloadType) writeFieldBytes(chunks, 7, enc.encode(frame.payloadType));
  if (frame.payload?.byteLength) writeFieldBytes(chunks, 8, frame.payload);
  if (frame.logIdNew) writeFieldBytes(chunks, 9, enc.encode(frame.logIdNew));
  return concat(chunks);
}

interface Cursor {
  data: Uint8Array;
  pos: number;
  end: number;
}

function readVarint(c: Cursor): bigint {
  let res = 0n;
  for (let i = 0; i < 10; i += 1) {
    if (c.pos >= c.end) throw new Pbbp2DecodeError('truncated varint');
    const b = c.data[c.pos++]!;
    if (i === 9 && b > 1) throw new Pbbp2DecodeError('varint exceeds 64 bits');
    res |= BigInt(b & 0x7f) << BigInt(i * 7);
    if ((b & 0x80) === 0) return res;
  }
  throw new Pbbp2DecodeError('unterminated varint');
}

function readTag(c: Cursor): { field: number; wire: number } {
  const raw = readVarint(c);
  if (raw > 0xffff_ffffn) throw new Pbbp2DecodeError('tag exceeds 32-bit range');
  const tag = Number(raw);
  const field = tag >>> 3;
  if (field === 0 || field > 0x1fff_ffff) throw new Pbbp2DecodeError(`invalid field: ${field}`);
  return { field, wire: tag & 7 };
}

function readSlice(c: Cursor, wire: number, name: string): Uint8Array {
  if (wire !== 2) throw new Pbbp2DecodeError(`bad wire ${wire} for ${name}`);
  const len = readVarint(c);
  if (len > BigInt(c.end - c.pos)) throw new Pbbp2DecodeError('length exceeds remaining bytes');
  const slice = c.data.subarray(c.pos, c.pos + Number(len));
  c.pos += Number(len);
  return slice;
}

function readUtf8(c: Cursor, wire: number, name: string): string {
  const slice = readSlice(c, wire, name);
  try {
    return dec.decode(slice);
  } catch {
    throw new Pbbp2DecodeError(`invalid UTF-8 in ${name}`);
  }
}

function readVarField(c: Cursor, wire: number, name: string): bigint {
  if (wire !== 0) throw new Pbbp2DecodeError(`bad wire ${wire} for ${name}`);
  return readVarint(c);
}

function skipField(c: Cursor, wire: number): void {
  if (wire === 0) readVarint(c);
  else if (wire === 1) {
    if (c.end - c.pos < 8) throw new Pbbp2DecodeError('truncated 64-bit field');
    c.pos += 8;
  } else if (wire === 2) readSlice(c, 2, 'unknown');
  else if (wire === 5) {
    if (c.end - c.pos < 4) throw new Pbbp2DecodeError('truncated 32-bit field');
    c.pos += 4;
  } else throw new Pbbp2DecodeError(`unsupported wire type: ${wire}`);
}

function decodeHeader(slice: Uint8Array): Pbbp2Header {
  const c: Cursor = { data: slice, pos: 0, end: slice.byteLength };
  let key = '';
  let value = '';
  while (c.pos < c.end) {
    const { field, wire } = readTag(c);
    if (field === 1) key = readUtf8(c, wire, 'Header.key');
    else if (field === 2) value = readUtf8(c, wire, 'Header.value');
    else skipField(c, wire);
  }
  return { key, value };
}

export function decodeFrame(bytes: Uint8Array, options?: Pbbp2DecodeOptions): Pbbp2Frame {
  const maxBytes = options?.maxBytes ?? DEFAULT_MAX_FRAME_BYTES;
  const maxHeaders = options?.maxHeaders ?? DEFAULT_MAX_HEADERS;
  if (bytes.byteLength > maxBytes) throw new Pbbp2DecodeError('frame exceeds maxBytes');

  const c: Cursor = { data: bytes, pos: 0, end: bytes.byteLength };
  const frame: Pbbp2Frame = { seqId: 0n, logId: 0n, service: 0, method: 0, headers: [] };
  while (c.pos < c.end) {
    const { field, wire } = readTag(c);
    if (field === 1) frame.seqId = readVarField(c, wire, 'SeqID');
    else if (field === 2) frame.logId = readVarField(c, wire, 'LogID');
    else if (field === 3)
      frame.service = Number(BigInt.asIntN(32, readVarField(c, wire, 'service')));
    else if (field === 4) frame.method = Number(BigInt.asIntN(32, readVarField(c, wire, 'method')));
    else if (field === 5) {
      if (frame.headers.length >= maxHeaders) throw new Pbbp2DecodeError('too many headers');
      frame.headers.push(decodeHeader(readSlice(c, wire, 'headers')));
    } else if (field === 6) frame.payloadEncoding = readUtf8(c, wire, 'payload_encoding');
    else if (field === 7) frame.payloadType = readUtf8(c, wire, 'payload_type');
    else if (field === 8) frame.payload = readSlice(c, wire, 'payload').slice();
    else if (field === 9) frame.logIdNew = readUtf8(c, wire, 'LogIDNew');
    else skipField(c, wire);
  }
  return frame;
}

const B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
const B64_INV = new Int16Array(128).fill(-1);
for (let i = 0; i < 64; i += 1) B64_INV[B64.charCodeAt(i)] = i;

export function bytesToBase64(bytes: Uint8Array): string {
  if (bytes.length === 0) return '';
  if (typeof btoa === 'function') {
    const chunks: string[] = [];
    for (let i = 0; i < bytes.length; i += 0x8000) {
      chunks.push(String.fromCharCode(...bytes.subarray(i, i + 0x8000)));
    }
    return btoa(chunks.join(''));
  }
  const chunks: string[] = [];
  for (let i = 0; i < bytes.length; i += 0x7fff * 3) {
    const end = Math.min(bytes.length, i + 0x7fff * 3);
    const out: string[] = [];
    for (let j = i; j < end; j += 3) {
      const n = (bytes[j]! << 16) | ((bytes[j + 1] ?? 0) << 8) | (bytes[j + 2] ?? 0);
      out.push(
        B64[(n >>> 18) & 63]! +
          B64[(n >>> 12) & 63]! +
          (j + 1 < bytes.length ? B64[(n >>> 6) & 63]! : '=') +
          (j + 2 < bytes.length ? B64[n & 63]! : '='),
      );
    }
    chunks.push(out.join(''));
  }
  return chunks.join('');
}

export function base64ToBytes(encoded: string): Uint8Array {
  const s = encoded.trim();
  if (!s) return new Uint8Array(0);
  if (s.length % 4 !== 0) throw new Pbbp2DecodeError('invalid base64 length');
  const pad = s.endsWith('==') ? 2 : s.endsWith('=') ? 1 : 0;
  const out = new Uint8Array((s.length / 4) * 3 - pad);
  for (let i = 0, o = 0; i < s.length; i += 4) {
    const last = i + 4 === s.length;
    const v = (idx: number, allowPad: boolean) => {
      const ch = s.charCodeAt(idx);
      if (allowPad && ch === 61) return 0;
      const d = ch < 128 ? B64_INV[ch]! : -1;
      if (d < 0) throw new Pbbp2DecodeError('invalid base64 character');
      return d;
    };
    const n =
      (v(i, false) << 18) |
      (v(i + 1, false) << 12) |
      (v(i + 2, last && pad === 2) << 6) |
      v(i + 3, last && pad >= 1);
    out[o++] = (n >>> 16) & 255;
    if (o < out.length) out[o++] = (n >>> 8) & 255;
    if (o < out.length) out[o++] = n & 255;
  }
  return out;
}
