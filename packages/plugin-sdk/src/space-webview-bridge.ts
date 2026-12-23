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

import type { GlobalSpaceBridge, SpaceModelShareClient } from './space.js';

export interface SpaceWebViewBridge extends GlobalSpaceBridge {
  readonly hostContext: SpaceWebViewHostContext;
  readonly modelShare: SpaceModelShareClient;
  ready(): void;
  send(payload: unknown): void;
  sendBinary(bytes: Uint8Array | ArrayBuffer): void;
}

declare global {
  interface Window {
    readonly SpaceBridge: SpaceWebViewBridge;
  }
}

export const SPACE_WEB_SCHEME = 'maka-space';
export const SPACE_BRIDGE_ENVELOPE_MARKER = '__makaSpaceBridge';

export interface SpaceWebViewHostContext {
  locale: string;
  theme?: 'light' | 'dark' | string;
  spaceId: string;
  roomId: string;
  runtime: 'webview';
  isCommunity?: boolean;
}

export type SpaceWebViewHostEnvelope =
  | {
      [SPACE_BRIDGE_ENVELOPE_MARKER]: 1;
      kind: 'message';
      payload: unknown;
    }
  | {
      [SPACE_BRIDGE_ENVELOPE_MARKER]: 1;
      kind: 'binary';
      data: string;
    }
  | {
      [SPACE_BRIDGE_ENVELOPE_MARKER]: 1;
      kind: 'host_context';
      context: Partial<SpaceWebViewHostContext>;
    };

export type SpaceWebViewGuestEvent =
  | { kind: 'ready' }
  | { kind: 'message'; payload: unknown }
  | { kind: 'binary'; bytes: Uint8Array };

const BASE64_ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';

export function encodeBytesBase64(bytes: Uint8Array): string {
  let out = '';
  const len = bytes.length;
  for (let i = 0; i < len; i += 3) {
    const a = bytes[i];
    const b = i + 1 < len ? bytes[i + 1] : 0;
    const c = i + 2 < len ? bytes[i + 2] : 0;
    const triple = (a << 16) | (b << 8) | c;
    out += BASE64_ALPHABET[(triple >> 18) & 0x3f];
    out += BASE64_ALPHABET[(triple >> 12) & 0x3f];
    out += i + 1 < len ? BASE64_ALPHABET[(triple >> 6) & 0x3f] : '=';
    out += i + 2 < len ? BASE64_ALPHABET[triple & 0x3f] : '=';
  }
  return out;
}

export function decodeBytesBase64(base64: string): Uint8Array {
  const cleaned = base64.replace(/[^A-Za-z0-9+/=]/g, '');
  const len = cleaned.length;
  if (len === 0) return new Uint8Array(0);
  let padding = 0;
  if (cleaned.endsWith('==')) padding = 2;
  else if (cleaned.endsWith('=')) padding = 1;
  const out = new Uint8Array(((len * 3) >> 2) - padding);
  let outIdx = 0;
  for (let i = 0; i < len; i += 4) {
    const c0 = BASE64_ALPHABET.indexOf(cleaned[i]);
    const c1 = BASE64_ALPHABET.indexOf(cleaned[i + 1]);
    const c2 = cleaned[i + 2] === '=' ? 0 : BASE64_ALPHABET.indexOf(cleaned[i + 2]);
    const c3 = cleaned[i + 3] === '=' ? 0 : BASE64_ALPHABET.indexOf(cleaned[i + 3]);
    const triple = (c0 << 18) | (c1 << 12) | (c2 << 6) | c3;
    if (outIdx < out.length) out[outIdx++] = (triple >> 16) & 0xff;
    if (outIdx < out.length) out[outIdx++] = (triple >> 8) & 0xff;
    if (outIdx < out.length) out[outIdx++] = triple & 0xff;
  }
  return out;
}

export function buildSpaceWebUrl(mountId: string, entryPath: string): string {
  const normalizedEntry = entryPath.replace(/^\/+/, '') || 'index.html';
  return `${SPACE_WEB_SCHEME}://${mountId}/${normalizedEntry}`;
}

export interface SpaceAssetChunkFrame {
  path: string;
  data: string;
  chunkIndex?: number;
  chunkCount?: number;
}

/** Reassembles single-frame and multi-chunk WebView space asset frames into base64 strings by path. */
export class SpaceAssetAssembler {
  private singles = new Map<string, string>();
  private chunked = new Map<string, { total: number; parts: Array<string | undefined> }>();

  push(frame: SpaceAssetChunkFrame): void {
    const total = frame.chunkCount ?? 1;
    const index = frame.chunkIndex ?? 0;
    if (!Number.isInteger(total) || total < 1) {
      throw new Error(`Invalid asset chunkCount for "${frame.path}": ${String(total)}`);
    }
    if (!Number.isInteger(index) || index < 0 || index >= total) {
      throw new Error(
        `Invalid asset chunkIndex ${String(index)} / ${String(total)} for "${frame.path}"`,
      );
    }
    if (total === 1) {
      this.chunked.delete(frame.path);
      this.singles.set(frame.path, frame.data);
      return;
    }
    this.singles.delete(frame.path);
    let entry = this.chunked.get(frame.path);
    if (!entry || entry.total !== total) {
      entry = { total, parts: new Array<string | undefined>(total) };
      this.chunked.set(frame.path, entry);
    }
    entry.parts[index] = frame.data;
  }

  finalize(): Record<string, string> {
    const out: Record<string, string> = {};
    for (const [path, data] of this.singles) {
      out[path] = data;
    }
    for (const [path, entry] of this.chunked) {
      let canDirectConcat = true;
      for (let i = 0; i < entry.total; i += 1) {
        const chunk = entry.parts[i];
        if (chunk === undefined) {
          throw new Error(
            `Incomplete chunked asset "${path}": missing chunk ${i} of ${entry.total}`,
          );
        }
        if (i + 1 < entry.total && (chunk.endsWith('=') || chunk.length % 4 !== 0)) {
          canDirectConcat = false;
        }
      }
      if (canDirectConcat) {
        out[path] = (entry.parts as string[]).join('');
        continue;
      }
      const decodedParts: Uint8Array[] = [];
      let totalBytes = 0;
      for (let i = 0; i < entry.total; i += 1) {
        const bytes = decodeBytesBase64(entry.parts[i]!);
        decodedParts.push(bytes);
        totalBytes += bytes.length;
      }
      const combined = new Uint8Array(totalBytes);
      let offset = 0;
      for (const part of decodedParts) {
        combined.set(part, offset);
        offset += part.length;
      }
      out[path] = encodeBytesBase64(combined);
    }
    return out;
  }

  clear(): void {
    this.singles.clear();
    this.chunked.clear();
  }
}

export function encodeHostToWebViewMessage(payload: unknown): string {
  const envelope: SpaceWebViewHostEnvelope = {
    [SPACE_BRIDGE_ENVELOPE_MARKER]: 1,
    kind: 'message',
    payload,
  };
  return JSON.stringify(envelope);
}

export function encodeHostToWebViewBinary(bytes: Uint8Array): string {
  const envelope: SpaceWebViewHostEnvelope = {
    [SPACE_BRIDGE_ENVELOPE_MARKER]: 1,
    kind: 'binary',
    data: encodeBytesBase64(bytes),
  };
  return JSON.stringify(envelope);
}

export function encodeHostToWebViewContext(context: Partial<SpaceWebViewHostContext>): string {
  const envelope: SpaceWebViewHostEnvelope = {
    [SPACE_BRIDGE_ENVELOPE_MARKER]: 1,
    kind: 'host_context',
    context,
  };
  return JSON.stringify(envelope);
}

export function parseWebViewToHostEnvelope(raw: string): SpaceWebViewGuestEvent | null {
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown> | null;
    if (!parsed || typeof parsed !== 'object') return null;
    if (parsed[SPACE_BRIDGE_ENVELOPE_MARKER] !== 1) return null;
    if (parsed.kind === 'ready') {
      return { kind: 'ready' };
    }
    if (parsed.kind === 'message') {
      return { kind: 'message', payload: parsed.payload };
    }
    if (parsed.kind === 'binary' && typeof parsed.data === 'string') {
      return { kind: 'binary', bytes: decodeBytesBase64(parsed.data) };
    }
    return null;
  } catch {
    return null;
  }
}

export function buildWebViewSpaceBridgeScript(initialContext: SpaceWebViewHostContext): string {
  const initialJson = JSON.stringify(initialContext);
  return [
    '(function () {',
    "  if (typeof window === 'undefined' || window.SpaceBridge) return;",
    `  var MARKER = ${JSON.stringify(SPACE_BRIDGE_ENVELOPE_MARKER)};`,
    `  var hostContext = Object.assign({ runtime: "webview" }, ${initialJson});`,
    '  var msgListeners = [];',
    '  var binListeners = [];',
    '  var msgInbox = [];',
    '  var binInbox = [];',
    '  var readySent = false;',
    '  function toUint8(input) {',
    '    if (input instanceof Uint8Array) return input;',
    '    if (ArrayBuffer.isView(input)) return new Uint8Array(input.buffer, input.byteOffset, input.byteLength);',
    "    if (input instanceof ArrayBuffer || Object.prototype.toString.call(input) === '[object ArrayBuffer]') return new Uint8Array(input);",
    "    throw new TypeError('SpaceBridge.sendBinary expects Uint8Array or ArrayBuffer');",
    '  }',
    '  function encodeBase64(bytes) {',
    '    var chunkSize = 0x8000;',
    '    var parts = [];',
    '    for (var i = 0; i < bytes.length; i += chunkSize) {',
    '      var slice = bytes.subarray(i, Math.min(i + chunkSize, bytes.length));',
    "      var str = '';",
    '      for (var j = 0; j < slice.length; j++) str += String.fromCharCode(slice[j]);',
    '      parts.push(str);',
    '    }',
    "    return btoa(parts.join(''));",
    '  }',
    '  function decodeBase64(b64) {',
    '    var bin = atob(b64);',
    '    var out = new Uint8Array(bin.length);',
    '    for (var i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);',
    '    return out;',
    '  }',
    '  function postRaw(obj) {',
    '    var serialized = JSON.stringify(obj);',
    "    if (window.nsh && typeof window.nsh.postMessage === 'function') {",
    '      window.nsh.postMessage(serialized);',
    "    } else if (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.nsh && typeof window.webkit.messageHandlers.nsh.postMessage === 'function') {",
    '      window.webkit.messageHandlers.nsh.postMessage(serialized);',
    "    } else if (obj.payload && obj.payload.type === 'model_share_request') {",
    "      throw new Error('model_sharing_unavailable');",
    '    }',
    '  }',
    '  function makeEnvelope(kind, extra) {',
    '    var env = { kind: kind };',
    '    env[MARKER] = 1;',
    '    if (extra) Object.assign(env, extra);',
    '    return env;',
    '  }',
    '  function send(payload) {',
    "    if (payload && payload.type === 'model_share_request') return sendShare(payload, null);",
    "    postRaw(makeEnvelope('message', { payload: payload }));",
    '  }',
    "  function sendBinary(input) { postRaw(makeEnvelope('binary', { data: encodeBase64(toUint8(input)) })); }",
    "  function ready() { if (readySent) return; readySent = true; postRaw(makeEnvelope('ready')); }",
    '  var shareRequests = new Map();',
    '  var shareSequence = 0;',
    "  window.addEventListener('pagehide', function () {",
    '    Array.from(shareRequests.keys()).forEach(function (requestId) {',
    "      handleIncoming(makeEnvelope('message', { payload: { type: 'model_share_result', requestId: requestId, ok: false, error: 'model_sharing_unavailable' } }));",
    '    });',
    '  });',
    '  function sendShare(payload, pending) {',
    '    var command = payload.command;',
    "    if (command.op === 'createInvite' || command.op === 'updateShareLimit') {",
    "      ['tokenLimit', 'expiresAtMs'].forEach(function (key) {",
    '        var value = command.input[key];',
    "        if (value != null && (typeof value !== 'number' || !Number.isSafeInteger(value) || value <= 0)) throw new Error(key + ' must be positive');",
    '      });',
    '    }',
    '    shareRequests.set(payload.requestId, pending);',
    '    try {',
    "      postRaw(makeEnvelope('message', { payload: payload }));",
    '    } catch (error) {',
    '      shareRequests.delete(payload.requestId);',
    '      throw error;',
    '    }',
    '  }',
    '  function shareMethod(op) {',
    '    return function (input) {',
    "      var requestId = 'web_share_' + (++shareSequence);",
    '      return new Promise(function (resolve, reject) {',
    "        sendShare({ type: 'model_share_request', requestId: requestId, command: { op: op, input: input } }, { resolve: resolve, reject: reject });",
    '      });',
    '    };',
    '  }',
    '  function reportLater(error) {',
    '    queueMicrotask(function () { throw error; });',
    '  }',
    '  function onMessage(cb) {',
    "    if (typeof cb !== 'function') throw new TypeError('SpaceBridge.onMessage expects a function');",
    '    msgListeners.push(cb);',
    '    if (msgInbox.length > 0) {',
    '      var queued = msgInbox.splice(0, msgInbox.length);',
    '      for (var i = 0; i < queued.length; i++) {',
    '        try { cb(queued[i]); } catch (error) { reportLater(error); }',
    '      }',
    '    }',
    '    return function () { var idx = msgListeners.indexOf(cb); if (idx >= 0) msgListeners.splice(idx, 1); };',
    '  }',
    '  function onBinary(cb) {',
    "    if (typeof cb !== 'function') throw new TypeError('SpaceBridge.onBinary expects a function');",
    '    binListeners.push(cb);',
    '    if (binInbox.length > 0) {',
    '      var queued = binInbox.splice(0, binInbox.length);',
    '      for (var i = 0; i < queued.length; i++) {',
    '        try { cb(queued[i]); } catch (error) { reportLater(error); }',
    '      }',
    '    }',
    '    return function () { var idx = binListeners.indexOf(cb); if (idx >= 0) binListeners.splice(idx, 1); };',
    '  }',
    '  function handleIncoming(raw) {',
    '    var data = raw;',
    "    if (typeof data === 'string') { try { data = JSON.parse(data); } catch (_) { return; } }",
    "    if (!data || typeof data !== 'object' || data[MARKER] !== 1) return;",
    "    if (data.kind === 'host_context' && data.context && typeof data.context === 'object') {",
    '      Object.assign(hostContext, data.context);',
    '      return;',
    '    }',
    "    if (data.kind === 'message') {",
    "      if (data.payload && data.payload.type === 'model_share_result') {",
    '        var reply = data.payload;',
    '        var pending = shareRequests.get(reply.requestId);',
    '        if (!shareRequests.delete(reply.requestId)) return;',
    '        if (pending) {',
    '          if (reply.ok) pending.resolve(reply.data);',
    '          else pending.reject(new Error(reply.error));',
    '          return;',
    '        }',
    '      }',
    "      if (data.payload && typeof data.payload === 'object' && data.payload.type === 'host_context') {",
    "        if (typeof data.payload.locale === 'string') hostContext.locale = data.payload.locale;",
    "        if (typeof data.payload.theme === 'string') hostContext.theme = data.payload.theme;",
    '      }',
    '      if (msgListeners.length === 0) { msgInbox.push(data.payload); } else {',
    '        var copy = msgListeners.slice();',
    '        for (var i = 0; i < copy.length; i++) {',
    '          try { copy[i](data.payload); } catch (error) { reportLater(error); }',
    '        }',
    '      }',
    '      return;',
    '    }',
    "    if (data.kind === 'binary' && typeof data.data === 'string') {",
    '      var bytes = decodeBase64(data.data);',
    '      if (binListeners.length === 0) { binInbox.push(bytes); } else {',
    '        var bcopy = binListeners.slice();',
    '        for (var j = 0; j < bcopy.length; j++) {',
    '          try { bcopy[j](bytes); } catch (error) { reportLater(error); }',
    '        }',
    '      }',
    '    }',
    '  }',
    "  window.addEventListener('message', function (ev) { handleIncoming(ev && ev.data !== undefined ? ev.data : ev); });",
    '  var bridge = {',
    '    modelShare: Object.freeze({',
    "      listShareableModels: shareMethod('listShareableModels'),",
    "      createInvite: shareMethod('createInvite'),",
    "      updateShareLimit: shareMethod('updateShareLimit'),",
    "      acceptInvite: shareMethod('acceptInvite'),",
    "      listShares: shareMethod('listShares'),",
    "      revokeShare: shareMethod('revokeShare'),",
    '    }),',
    '    ready: ready,',
    '    send: send,',
    '    postMessage: send,',
    '    sendBinary: sendBinary,',
    '    postBinary: sendBinary,',
    '    onMessage: onMessage,',
    '    onBinary: onBinary,',
    '    get hostContext() { return Object.assign({}, hostContext); },',
    '  };',
    "  Object.defineProperty(window, 'SpaceBridge', { value: Object.freeze(bridge), writable: false, enumerable: true, configurable: false });",
    "  if (typeof document !== 'undefined' && document.readyState === 'loading') {",
    "    document.addEventListener('DOMContentLoaded', ready, { once: true });",
    '  } else {',
    '    queueMicrotask(ready);',
    '  }',
    '})();',
  ].join('\n');
}
