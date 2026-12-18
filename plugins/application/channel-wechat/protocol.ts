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

import { DEFAULT_ILINK_BASE_URL } from './contract.js';

export const ILINK_CHANNEL_VERSION = '0.1.0';
export const ILINK_BOT_TYPE = '3';
export const ILINK_CONTEXT_EXPIRED_CODE = -2;
export const ILINK_SESSION_EXPIRED_CODE = -14;
export const ILINK_MAX_TEXT_LENGTH = 4000;
export const ILINK_CHUNK_TARGET_LENGTH = 3800;
export const ILINK_MAX_QR_CONTENT_BYTES = 512 * 1024;
export const ILINK_MAX_INBOUND_UTF8_BYTES = 64 * 1024;
export const ILINK_MAX_IDENTIFIER_UTF8_BYTES = 512;
export const ILINK_MAX_REPLY_TARGET_UTF8_BYTES = 64 * 1024;
export const ILINK_ATTACHMENT_PLACEHOLDER = '[attachment]';
export const ILINK_TRUSTED_DOMAIN_SUFFIX = 'weixin.qq.com';

export type IlinkErrorKind =
  | 'session_expired'
  | 'context_expired'
  | 'api_error'
  | 'protocol'
  | 'invalid_endpoint'
  | 'invalid_target'
  | 'http_error';

export class IlinkProtocolError extends Error {
  readonly kind: IlinkErrorKind;
  readonly code: number | null;
  readonly retryable: boolean;

  constructor(
    kind: IlinkErrorKind,
    message: string,
    options?: { code?: number | null; retryable?: boolean },
  ) {
    super(message);
    this.name = 'IlinkProtocolError';
    this.kind = kind;
    this.code = options?.code ?? null;
    this.retryable = options?.retryable ?? false;
  }
}

export interface IlinkQrCodePayload {
  /** Opaque polling token — keep inside Host memory, never log or send to UI. */
  qrToken: string;
  /** Content rendered as QR image or URL for the user to scan. */
  qrContent: string;
}

export interface IlinkSessionCredentials {
  token: string;
  botId: string;
  userId: string;
  baseUrl: string;
}

export type IlinkQrPollResult =
  | { status: 'waiting' }
  | { status: 'scanned' }
  | { status: 'expired' }
  | { status: 'confirmed'; session: IlinkSessionCredentials };

export interface IlinkReplyTarget {
  kind: 'wechat_ilink';
  userId: string;
  contextToken: string;
}

export interface IlinkInboundMessage {
  conversationId: string;
  senderId: string;
  externalMessageId: string;
  text: string;
  hasAttachments: boolean;
  replyTarget: IlinkReplyTarget;
}

export interface IlinkPollBatch {
  nextCursor: string;
  messages: IlinkInboundMessage[];
  skippedCount: number;
}

export interface IlinkBotRequestSpec {
  url: string;
  method: 'POST';
  headers: Record<string, string>;
  body: string;
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === 'object' && !Array.isArray(value);

function requiredString(obj: Record<string, unknown>, key: string): string {
  const raw = obj[key];
  if (typeof raw !== 'string' || raw.length === 0) {
    throw new IlinkProtocolError('protocol', `iLink field "${key}" is missing or empty`);
  }
  return raw;
}

export function utf8ByteLength(text: string): number {
  let bytes = 0;
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if (code <= 0x7f) {
      bytes += 1;
    } else if (code <= 0x7ff) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length) {
      const low = text.charCodeAt(i + 1);
      if (low >= 0xdc00 && low <= 0xdfff) {
        bytes += 4;
        i += 1;
      } else {
        bytes += 3;
      }
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

function hasControlChars(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    // Match Rust char::is_control (C0, DEL, and C1 control code points).
    if (code < 0x20 || (code >= 0x7f && code <= 0x9f)) return true;
  }
  return false;
}

function isValidChannelIdentifier(value: string): boolean {
  return (
    value.length > 0 &&
    utf8ByteLength(value) <= ILINK_MAX_IDENTIFIER_UTF8_BYTES &&
    !hasControlChars(value)
  );
}

function tryParseMessageId(raw: unknown): string | null {
  if (typeof raw === 'string') {
    return isValidChannelIdentifier(raw) ? raw : null;
  }
  if (typeof raw === 'number' && Number.isSafeInteger(raw)) {
    return String(raw);
  }
  return null;
}

const INTEGER_LITERAL_RE = /^-?(?:0|[1-9]\d*)$/;

/**
 * Parse iLink JSON while preserving exact 64-bit integer `message_id` tokens
 * via ES2025 `JSON.parse` reviver `context.source`. Real WeChat iLink
 * `getupdates` returns 64-bit integer message IDs (> Number.MAX_SAFE_INTEGER)
 * that lose low-bit precision and fail `Number.isSafeInteger` as JS numbers.
 */
export function parseIlinkJson(raw: string): unknown {
  if (!raw.includes('message_id') && !raw.includes('\\u')) {
    return JSON.parse(raw);
  }
  return JSON.parse(raw, (key: string, value: unknown, context?: { source?: string }) => {
    if (
      key === 'message_id' &&
      typeof value === 'number' &&
      typeof context?.source === 'string' &&
      context.source !== '-0' &&
      INTEGER_LITERAL_RE.test(context.source)
    ) {
      return context.source;
    }
    return value;
  });
}

const RFC1035_DNS_RE =
  /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)+$/;

function isLoopbackHost(hostname: string): boolean {
  return hostname === '127.0.0.1' || hostname === 'localhost' || hostname === '[::1]';
}

function isValidDnsHostname(hostname: string): boolean {
  if (hostname.length === 0 || hostname.length > 253) return false;
  if (!RFC1035_DNS_RE.test(hostname)) return false;
  const lastDot = hostname.lastIndexOf('.');
  const tld = hostname.slice(lastDot + 1);
  return /^[a-z]{2,}$/.test(tld);
}

function isSubdomainOrExact(hostname: string, suffix: string): boolean {
  const lower = hostname.toLowerCase();
  const expected = suffix.toLowerCase();
  return lower === expected || lower.endsWith(`.${expected}`);
}

interface ParsedUrl {
  protocol: string;
  hostname: string;
  port: string;
  origin: string;
  pathname: string;
}

/**
 * Pure URL parser (works identically in Deno/V8 plugin VM and Node without relying
 * on ambient WHATWG URL availability).
 */
function parseHttpUrl(raw: string): ParsedUrl {
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > 2048 || hasControlChars(trimmed) || /[\s\\%]/.test(trimmed)) {
    throw new IlinkProtocolError('invalid_endpoint', 'invalid iLink endpoint URL');
  }
  const match = /^(https?):\/\/([^/?#]+)([^?#]*)$/i.exec(trimmed);
  if (!match) {
    throw new IlinkProtocolError('invalid_endpoint', 'invalid iLink endpoint URL');
  }
  const protocol = match[1]!.toLowerCase();
  const authority = match[2]!;
  const pathname = match[3] || '/';
  if (authority.includes('@')) {
    throw new IlinkProtocolError('invalid_endpoint', 'iLink endpoint must not contain credentials');
  }
  let hostname = authority;
  let port = '';
  if (authority.startsWith('[')) {
    const end = authority.indexOf(']');
    if (end === -1) {
      throw new IlinkProtocolError('invalid_endpoint', 'invalid IPv6 host in iLink endpoint');
    }
    hostname = authority.slice(0, end + 1);
    const rest = authority.slice(end + 1);
    if (rest.startsWith(':')) port = rest.slice(1);
    else if (rest.length > 0) {
      throw new IlinkProtocolError('invalid_endpoint', 'invalid authority in iLink endpoint');
    }
  } else {
    const firstColon = authority.indexOf(':');
    const lastColon = authority.lastIndexOf(':');
    if (firstColon !== lastColon) {
      throw new IlinkProtocolError('invalid_endpoint', 'invalid authority in iLink endpoint');
    }
    if (lastColon !== -1) {
      hostname = authority.slice(0, lastColon);
      port = authority.slice(lastColon + 1);
    }
  }
  hostname = hostname.toLowerCase();
  if (!hostname) {
    throw new IlinkProtocolError('invalid_endpoint', 'missing hostname in iLink endpoint');
  }
  if (!isLoopbackHost(hostname) && !isValidDnsHostname(hostname)) {
    throw new IlinkProtocolError('invalid_endpoint', 'iLink endpoint hostname is not valid DNS');
  }
  if (port && (!/^\d+$/.test(port) || Number(port) < 1 || Number(port) > 65535)) {
    throw new IlinkProtocolError('invalid_endpoint', 'invalid port in iLink endpoint');
  }
  const normalizedPort =
    (protocol === 'https' && port === '443') || (protocol === 'http' && port === '80') ? '' : port;
  const origin = `${protocol}://${hostname}${normalizedPort ? `:${normalizedPort}` : ''}`;
  return { protocol, hostname, port: normalizedPort, origin, pathname };
}

function isValidQrHttpsUrl(raw: string): boolean {
  if (!raw || raw.length > 2048 || hasControlChars(raw) || /[\s\\]/.test(raw)) {
    return false;
  }
  const match = /^https:\/\/([^/?#]+)((?:\/[^?#]*)?(?:\?[^#]*)?(?:#.*)?)$/i.exec(raw);
  if (!match) return false;
  const authority = match[1]!;
  if (authority.includes('@') || authority.includes('%') || authority.startsWith('[')) {
    return false;
  }
  const firstColon = authority.indexOf(':');
  const lastColon = authority.lastIndexOf(':');
  if (firstColon !== lastColon) return false;
  const hostname = (lastColon === -1 ? authority : authority.slice(0, lastColon)).toLowerCase();
  const port = lastColon === -1 ? '' : authority.slice(lastColon + 1);
  if (!isValidDnsHostname(hostname)) return false;
  if (port && (!/^\d+$/.test(port) || Number(port) < 1 || Number(port) > 65535)) return false;
  return true;
}

/**
 * Normalize and validate a configured iLink base URL.
 * Defaults to https://ilinkai.weixin.qq.com when blank.
 * Restricts non-test endpoints to HTTPS on default port 443 under *.weixin.qq.com.
 * Allows http://127.0.0.1 / http://localhost ONLY when explicitly enabled for local tests.
 */
export function normalizeIlinkBaseUrl(
  raw?: string | null,
  options?: { allowLoopbackHttp?: boolean },
): string {
  const source = raw?.trim() ? raw.trim() : DEFAULT_ILINK_BASE_URL;
  const parsed = parseHttpUrl(source);
  const isLoopback = isLoopbackHost(parsed.hostname);
  if (isLoopback) {
    if (!options?.allowLoopbackHttp) {
      throw new IlinkProtocolError('invalid_endpoint', 'iLink endpoint must not target loopback');
    }
    const cleanPath = parsed.pathname.replace(/\/+$/, '');
    return `${parsed.origin}${cleanPath}`;
  }
  if (parsed.protocol !== 'https') {
    throw new IlinkProtocolError('invalid_endpoint', 'iLink endpoint must use HTTPS');
  }
  if (parsed.port) {
    throw new IlinkProtocolError('invalid_endpoint', 'iLink endpoint must use default HTTPS port');
  }
  if (!isSubdomainOrExact(parsed.hostname, ILINK_TRUSTED_DOMAIN_SUFFIX)) {
    throw new IlinkProtocolError('invalid_endpoint', 'untrusted iLink endpoint domain');
  }
  const cleanPath = parsed.pathname.replace(/\/+$/, '');
  return `${parsed.origin}${cleanPath}`;
}

/**
 * Validate a server-discovered baseurl returned by get_qrcode_status confirmation.
 * Accepts HTTPS endpoints under weixin.qq.com (default port) or matching the login origin exactly.
 */
export function validateDiscoveredBaseUrl(
  discoveredRaw: string,
  loginBaseUrl: string,
  options?: { allowLoopbackHttp?: boolean },
): string {
  const login = parseHttpUrl(normalizeIlinkBaseUrl(loginBaseUrl, options));
  const discovered = parseHttpUrl(normalizeIlinkBaseUrl(discoveredRaw, options));
  if (discovered.origin === login.origin) {
    const cleanPath = discovered.pathname.replace(/\/+$/, '');
    return `${discovered.origin}${cleanPath}`;
  }
  if (
    discovered.protocol === 'https' &&
    !discovered.port &&
    isSubdomainOrExact(discovered.hostname, ILINK_TRUSTED_DOMAIN_SUFFIX)
  ) {
    const cleanPath = discovered.pathname.replace(/\/+$/, '');
    return `${discovered.origin}${cleanPath}`;
  }
  throw new IlinkProtocolError('invalid_endpoint', 'untrusted iLink login base URL');
}

function joinEndpoint(
  baseUrl: string,
  segments: readonly string[],
  query?: Record<string, string>,
): string {
  const cleanBase = baseUrl.replace(/\/+$/, '');
  const path = segments.map((s) => encodeURIComponent(s)).join('/');
  if (!query) return `${cleanBase}/${path}`;
  const qs = Object.entries(query)
    .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(v)}`)
    .join('&');
  return qs ? `${cleanBase}/${path}?${qs}` : `${cleanBase}/${path}`;
}

export function buildGetQrCodeUrl(baseUrl: string): string {
  return joinEndpoint(baseUrl, ['ilink', 'bot', 'get_bot_qrcode'], { bot_type: ILINK_BOT_TYPE });
}

export function buildPollQrStatusUrl(baseUrl: string, qrToken: string): string {
  return joinEndpoint(baseUrl, ['ilink', 'bot', 'get_qrcode_status'], { qrcode: qrToken });
}

export function buildPollQrStatusHeaders(): Record<string, string> {
  return {
    'iLink-App-ClientVersion': '1',
  };
}

/** Pure ASCII base64 encoder (no reliance on Buffer, works in V8 plugin VM & Node). */
export function encodeAsciiBase64(ascii: string): string {
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  let out = '';
  for (let i = 0; i < ascii.length; i += 3) {
    const a = ascii.charCodeAt(i) & 0xff;
    const hasB = i + 1 < ascii.length;
    const hasC = i + 2 < ascii.length;
    const b = hasB ? ascii.charCodeAt(i + 1) & 0xff : 0;
    const c = hasC ? ascii.charCodeAt(i + 2) & 0xff : 0;
    const triplet = (a << 16) | (b << 8) | c;
    out += alphabet[(triplet >> 18) & 0x3f];
    out += alphabet[(triplet >> 12) & 0x3f];
    out += hasB ? alphabet[(triplet >> 6) & 0x3f] : '=';
    out += hasC ? alphabet[triplet & 0x3f] : '=';
  }
  return out;
}

export function randomWechatUin(rng: () => number = Math.random): string {
  const n = Math.floor(rng() * 0x1_0000_0000) >>> 0;
  return encodeAsciiBase64(String(n));
}

export function buildBotCallRequest(
  baseUrl: string,
  token: string,
  method: string,
  body: Record<string, unknown>,
  uin?: string,
): IlinkBotRequestSpec {
  const payload = {
    ...body,
    base_info: { channel_version: ILINK_CHANNEL_VERSION },
  };
  return {
    url: joinEndpoint(baseUrl, ['ilink', 'bot', method]),
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
      Authorization: `Bearer ${token}`,
      AuthorizationType: 'ilink_bot_token',
      'X-WECHAT-UIN': uin ?? randomWechatUin(),
    },
    body: JSON.stringify(payload),
  };
}

export function checkIlinkResponseCode(response: unknown): Record<string, unknown> {
  if (!isRecord(response)) {
    throw new IlinkProtocolError('protocol', 'iLink response must be a JSON object');
  }
  const codes: Array<{ key: 'errcode' | 'ret'; code: number }> = [];
  for (const key of ['errcode', 'ret'] as const) {
    if (key in response && response[key] !== undefined && response[key] !== null) {
      const code = response[key];
      if (typeof code !== 'number' || !Number.isInteger(code)) {
        throw new IlinkProtocolError('protocol', `invalid iLink ${key} field`);
      }
      codes.push({ key, code });
    }
  }
  for (const entry of codes) {
    if (entry.code === ILINK_SESSION_EXPIRED_CODE) {
      throw new IlinkProtocolError('session_expired', 'iLink session expired (-14)', {
        code: entry.code,
        retryable: false,
      });
    }
  }
  for (const entry of codes) {
    if (entry.code !== 0) {
      throw new IlinkProtocolError('api_error', `iLink API error (${entry.key}=${entry.code})`, {
        code: entry.code,
        retryable: entry.code < 0,
      });
    }
  }
  return response;
}

export function checkSendMessageResponseCode(response: unknown): Record<string, unknown> {
  try {
    return checkIlinkResponseCode(response);
  } catch (error) {
    // iLink returns -2 on sendmessage when the per-chat context_token is rejected (e.g. 24h window expired or proactive quota hit); retrying the same token cannot succeed.
    if (
      error instanceof IlinkProtocolError &&
      error.kind === 'api_error' &&
      error.code === ILINK_CONTEXT_EXPIRED_CODE
    ) {
      throw new IlinkProtocolError(
        'context_expired',
        'iLink context token expired or rejected (-2)',
        {
          code: ILINK_CONTEXT_EXPIRED_CODE,
          retryable: false,
        },
      );
    }
    throw error;
  }
}

export function decodeQrCodeResponse(raw: unknown): IlinkQrCodePayload {
  const obj = checkIlinkResponseCode(raw);
  const qrToken = requiredString(obj, 'qrcode');
  const qrContent = requiredString(obj, 'qrcode_img_content');
  if (qrContent.length > ILINK_MAX_QR_CONTENT_BYTES) {
    throw new IlinkProtocolError('protocol', 'iLink QR payload exceeds size limit');
  }
  if (qrContent.startsWith('data:')) {
    if (!/^data:image\/png;base64,[A-Za-z0-9+/]+={0,2}$/.test(qrContent)) {
      throw new IlinkProtocolError('protocol', 'iLink QR data URI must be a valid PNG data URI');
    }
  } else if (!isValidQrHttpsUrl(qrContent)) {
    throw new IlinkProtocolError(
      'protocol',
      'iLink QR content must be a valid HTTPS URL or PNG data URI',
    );
  }
  return { qrToken, qrContent };
}

export function decodeQrStatusResponse(
  raw: unknown,
  loginBaseUrl: string,
  options?: { allowLoopbackHttp?: boolean },
): IlinkQrPollResult {
  const obj = checkIlinkResponseCode(raw);
  const status = requiredString(obj, 'status');
  switch (status) {
    case 'wait':
      return { status: 'waiting' };
    case 'scaned':
    case 'scanned':
      return { status: 'scanned' };
    case 'expired':
      return { status: 'expired' };
    case 'confirmed': {
      const discoveredRaw =
        typeof obj.baseurl === 'string' && obj.baseurl.trim().length > 0
          ? obj.baseurl.trim()
          : null;
      const baseUrl = discoveredRaw
        ? validateDiscoveredBaseUrl(discoveredRaw, loginBaseUrl, options)
        : normalizeIlinkBaseUrl(loginBaseUrl, options);
      return {
        status: 'confirmed',
        session: {
          token: requiredString(obj, 'bot_token'),
          botId: requiredString(obj, 'ilink_bot_id'),
          userId: requiredString(obj, 'ilink_user_id'),
          baseUrl,
        },
      };
    }
    default:
      throw new IlinkProtocolError('protocol', `unknown iLink QR status: ${status}`);
  }
}

/**
 * Truncate a UTF-16 string to at most maxBytes UTF-8 bytes without splitting
 * multi-byte code points or UTF-16 surrogate pairs.
 */
export function truncateUtf8Safe(
  text: string,
  maxBytes: number = ILINK_MAX_INBOUND_UTF8_BYTES,
): string {
  if (maxBytes <= 0 || text.length === 0) return '';
  if (text.length * 3 <= maxBytes) return text;
  let bytes = 0;
  let i = 0;
  while (i < text.length) {
    const code = text.charCodeAt(i);
    let charUnits = 1;
    let charBytes = 1;
    if (code <= 0x7f) {
      charBytes = 1;
    } else if (code <= 0x7ff) {
      charBytes = 2;
    } else if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length) {
      const low = text.charCodeAt(i + 1);
      if (low >= 0xdc00 && low <= 0xdfff) {
        charUnits = 2;
        charBytes = 4;
      } else {
        charBytes = 3;
      }
    } else {
      charBytes = 3;
    }
    if (bytes + charBytes > maxBytes) {
      return text.slice(0, i);
    }
    bytes += charBytes;
    i += charUnits;
  }
  return text;
}

export function decodeGetUpdatesResponse(raw: unknown, previousCursor: string): IlinkPollBatch {
  const obj = checkIlinkResponseCode(raw);
  let nextCursor = previousCursor;
  if ('get_updates_buf' in obj && obj.get_updates_buf !== undefined) {
    if (typeof obj.get_updates_buf !== 'string') {
      throw new IlinkProtocolError('protocol', 'invalid iLink get_updates_buf cursor');
    }
    nextCursor = obj.get_updates_buf;
  }
  const messages: IlinkInboundMessage[] = [];
  let skippedCount = 0;
  if ('msgs' in obj && obj.msgs !== undefined && obj.msgs !== null) {
    if (!Array.isArray(obj.msgs)) {
      throw new IlinkProtocolError('protocol', 'invalid iLink msgs array');
    }
    for (const entry of obj.msgs) {
      if (!isRecord(entry)) {
        skippedCount += 1;
        continue;
      }
      if (entry.message_type !== 1) continue;
      if (!Array.isArray(entry.item_list)) {
        skippedCount += 1;
        continue;
      }
      const texts: string[] = [];
      let hasAttachments = false;
      for (const item of entry.item_list) {
        if (!isRecord(item)) continue;
        const itemType = item.type;
        if (itemType === 1) {
          const textItem = item.text_item;
          if (isRecord(textItem) && typeof textItem.text === 'string' && textItem.text.length > 0) {
            texts.push(textItem.text);
          }
        } else if (itemType === 3) {
          hasAttachments = true;
          const voiceItem = item.voice_item;
          if (
            isRecord(voiceItem) &&
            typeof voiceItem.text === 'string' &&
            voiceItem.text.length > 0
          ) {
            texts.push(voiceItem.text);
          }
        } else {
          hasAttachments = true;
        }
      }
      let normalizedText = truncateUtf8Safe(texts.join('\n'), ILINK_MAX_INBOUND_UTF8_BYTES);
      if (normalizedText.trim().length === 0) {
        if (!hasAttachments) continue;
        normalizedText = ILINK_ATTACHMENT_PLACEHOLDER;
      }
      const userId = typeof entry.from_user_id === 'string' ? entry.from_user_id : '';
      const contextToken = typeof entry.context_token === 'string' ? entry.context_token : '';
      const externalMessageId = tryParseMessageId(entry.message_id);
      if (!isValidChannelIdentifier(userId) || contextToken.length === 0 || !externalMessageId) {
        skippedCount += 1;
        continue;
      }
      const replyTarget: IlinkReplyTarget = {
        kind: 'wechat_ilink',
        userId,
        contextToken,
      };
      if (utf8ByteLength(JSON.stringify(replyTarget)) > ILINK_MAX_REPLY_TARGET_UTF8_BYTES) {
        skippedCount += 1;
        continue;
      }
      messages.push({
        conversationId: userId,
        senderId: userId,
        externalMessageId,
        text: normalizedText,
        hasAttachments,
        replyTarget,
      });
    }
  }
  return { nextCursor, messages, skippedCount };
}

export function parseReplyTarget(raw: unknown): IlinkReplyTarget | null {
  if (!isRecord(raw)) return null;
  const userId = typeof raw.userId === 'string' ? raw.userId.trim() : '';
  const contextToken = typeof raw.contextToken === 'string' ? raw.contextToken.trim() : '';
  if (!userId || !contextToken) return null;
  return {
    kind: 'wechat_ilink',
    userId,
    contextToken,
  };
}

export function buildSendMessageBody(
  target: IlinkReplyTarget,
  text: string,
  clientId: string,
): Record<string, unknown> {
  if (!target.userId || !target.contextToken) {
    throw new IlinkProtocolError('invalid_target', 'missing WeChat iLink reply target fields');
  }
  if (text.length === 0 || text.length > ILINK_MAX_TEXT_LENGTH) {
    throw new IlinkProtocolError('protocol', 'WeChat iLink message text exceeds length limit');
  }
  return {
    msg: {
      from_user_id: '',
      to_user_id: target.userId,
      client_id: clientId,
      message_type: 2,
      message_state: 2,
      context_token: target.contextToken,
      item_list: [{ type: 1, text_item: { text } }],
    },
  };
}

/**
 * Split long outbound replies into bounded chunks under iLink's 4000-char limit.
 * Prefers paragraph/newline/space boundaries and never splits UTF-16 surrogate pairs.
 */
export function splitOutboundText(
  text: string,
  maxLength: number = ILINK_CHUNK_TARGET_LENGTH,
): string[] {
  const limit = Math.max(16, Math.min(maxLength, ILINK_MAX_TEXT_LENGTH));
  if (text.length === 0) return [];
  if (text.length <= limit) return [text];

  const chunks: string[] = [];
  let offset = 0;
  while (offset < text.length) {
    if (text.length - offset <= limit) {
      chunks.push(text.slice(offset));
      break;
    }
    let end = offset + limit;
    // Avoid splitting a UTF-16 surrogate pair in half.
    const high = text.charCodeAt(end - 1);
    if (high >= 0xd800 && high <= 0xdbff) {
      end -= 1;
    }
    const windowStart = offset + Math.floor(limit * 0.5);
    const slice = text.slice(offset, end);
    let cut = -1;
    const doubleNewline = slice.lastIndexOf('\n\n');
    if (doubleNewline !== -1 && offset + doubleNewline >= windowStart) {
      cut = offset + doubleNewline + 2;
    } else {
      const singleNewline = slice.lastIndexOf('\n');
      if (singleNewline !== -1 && offset + singleNewline >= windowStart) {
        cut = offset + singleNewline + 1;
      } else {
        const space = slice.lastIndexOf(' ');
        if (space !== -1 && offset + space >= windowStart) {
          cut = offset + space + 1;
        }
      }
    }
    const nextEnd = cut > offset ? cut : end;
    chunks.push(text.slice(offset, nextEnd));
    offset = nextEnd;
  }
  return chunks;
}

export function serializeVaultCredential(session: IlinkSessionCredentials): string {
  return JSON.stringify({
    v: 1,
    token: session.token,
    botId: session.botId,
    userId: session.userId,
    baseUrl: session.baseUrl,
  });
}

export function parseVaultCredential(
  raw: string | null | undefined,
  options?: { allowLoopbackHttp?: boolean },
): IlinkSessionCredentials | null {
  if (!raw) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!isRecord(parsed)) return null;
  const token = typeof parsed.token === 'string' ? parsed.token.trim() : '';
  const botId = typeof parsed.botId === 'string' ? parsed.botId.trim() : '';
  const userId = typeof parsed.userId === 'string' ? parsed.userId.trim() : '';
  const baseUrlRaw = typeof parsed.baseUrl === 'string' ? parsed.baseUrl.trim() : '';
  if (!token) return null;
  try {
    const baseUrl = normalizeIlinkBaseUrl(baseUrlRaw || DEFAULT_ILINK_BASE_URL, options);
    return { token, botId, userId, baseUrl };
  } catch {
    return null;
  }
}

const REDACT_SECRET_KEYS =
  'qrcode|qr_token|qrToken|token|bot_token|botToken|context_token|contextToken|access_token|accessToken|refresh_token|refreshToken|secret|api_key|apiKey|password|passwd';
const REDACT_ESCAPED_JSON_RE = new RegExp(
  `(\\\\+"(?:${REDACT_SECRET_KEYS})\\\\+"\\s*:\\s*\\\\+")(?:\\\\(?!\\\\*")[\\s\\S]|[^\\\\"])*(\\\\+")`,
  'gi',
);
const REDACT_JSON_RE = new RegExp(
  `("(?:${REDACT_SECRET_KEYS})"\\s*:\\s*")(?:\\\\[\\s\\S]|[^"\\\\])*(")`,
  'gi',
);
const REDACT_KV_RE = new RegExp(
  `(^|[\\s?&;,("'{\\[])((?:${REDACT_SECRET_KEYS})\\s*=\\s*)([^&\\s;,"')\\]}]+)`,
  'gi',
);

/**
 * Strip tokens, URL query values, escaped/plain JSON secrets, and bare secret
 * key=value pairs from diagnostics before reporting to ChannelRuntime or callers.
 */
export function redactDiagnostic(input: string, maxLen = 240): string {
  const cleaned = input
    .replace(/Bearer\s+[^\s,;'"`)]+/gi, 'Bearer [redacted]')
    .replace(/(https?:\/\/[^?\s)'"`]+)\?([^\s)'"`]*)/gi, (_full, base: string, qs: string) => {
      const safeQs = qs
        .split('&')
        .map((pair) => {
          const eq = pair.indexOf('=');
          if (eq === -1) return '[redacted]';
          return `${pair.slice(0, eq + 1)}[redacted]`;
        })
        .join('&');
      return `${base}?${safeQs}`;
    })
    .replace(REDACT_ESCAPED_JSON_RE, '$1[redacted]$2')
    .replace(REDACT_JSON_RE, '$1[redacted]$2')
    .replace(REDACT_KV_RE, '$1$2[redacted]')
    .replace(/[\r\n\t]+/g, ' ')
    .trim();
  if (cleaned.length <= maxLen) return cleaned;
  return `${cleaned.slice(0, maxLen - 3)}...`;
}
