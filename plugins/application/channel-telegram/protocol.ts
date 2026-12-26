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

import { DEFAULT_TELEGRAM_API_BASE_URL, type TelegramChatScope } from './contract.js';

export const TELEGRAM_MAX_TEXT_LENGTH = 4096;
export const TELEGRAM_MAX_CAPTION_LENGTH = 1024;
export const TELEGRAM_MAX_MEDIA_BYTES = 20 * 1024 * 1024;
export const TELEGRAM_MAX_PHOTO_BYTES = 10 * 1024 * 1024;
export const TELEGRAM_LONG_POLL_SECONDS = 25;
export const TELEGRAM_MAX_INBOUND_UTF8_BYTES = 64 * 1024;
export const TELEGRAM_MAX_IDENTIFIER_UTF8_BYTES = 512;
export const TELEGRAM_MAX_REPLY_TARGET_UTF8_BYTES = 64 * 1024;
export const TELEGRAM_MAX_RETRY_AFTER_SECONDS = 300;
export const TELEGRAM_ATTACHMENT_PLACEHOLDER = '[attachment]';

export type TelegramErrorKind =
  | 'unauthorized'
  | 'conflict'
  | 'rate_limited'
  | 'api_error'
  | 'protocol'
  | 'invalid_endpoint'
  | 'invalid_token'
  | 'invalid_target'
  | 'http_error';

export class TelegramProtocolError extends Error {
  readonly kind: TelegramErrorKind;
  readonly code: number | null;
  readonly retryable: boolean;
  readonly retryAfterSeconds: number | null;

  constructor(
    kind: TelegramErrorKind,
    message: string,
    options?: {
      code?: number | null;
      retryable?: boolean;
      retryAfterSeconds?: number | null;
    },
  ) {
    super(redactDiagnostic(message));
    this.name = 'TelegramProtocolError';
    this.kind = kind;
    this.code = options?.code ?? null;
    this.retryable = options?.retryable ?? false;
    this.retryAfterSeconds = options?.retryAfterSeconds ?? null;
  }
}

export interface TelegramBotCredentials {
  token: string;
}

export interface TelegramBotIdentity {
  botId: string;
  username: string | null;
  firstName: string;
}

export type TelegramChatType = 'private' | 'group' | 'supergroup';

export interface TelegramReplyTarget {
  kind: 'telegram';
  chatId: string;
  chatType?: TelegramChatType;
  messageId?: number;
  replyToMessageId?: number;
  messageThreadId?: number;
}

export type TelegramMediaKind = 'image' | 'audio' | 'video' | 'file';

export interface TelegramInboundMedia {
  fileId: string;
  name: string;
  mimeType: string;
  bytes?: number;
  kind: TelegramMediaKind;
}

export interface TelegramInboundMessage {
  updateId: number;
  conversationId: string;
  senderId: string;
  externalMessageId: string;
  text: string;
  hasAttachments: boolean;
  media?: TelegramInboundMedia[];
  replyTarget: TelegramReplyTarget;
}

export interface TelegramPollBatch {
  nextOffset: number | null;
  messages: TelegramInboundMessage[];
  skippedCount: number;
}

export interface TelegramApiRequestSpec {
  url: string;
  method: 'POST';
  headers: Record<string, string>;
  body: string;
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === 'object' && !Array.isArray(value);

function utf8CharStep(text: string, index: number): { units: number; bytes: number } {
  const code = text.charCodeAt(index);
  if (code <= 0x7f) return { units: 1, bytes: 1 };
  if (code <= 0x7ff) return { units: 1, bytes: 2 };
  if (code >= 0xd800 && code <= 0xdbff && index + 1 < text.length) {
    const low = text.charCodeAt(index + 1);
    if (low >= 0xdc00 && low <= 0xdfff) return { units: 2, bytes: 4 };
  }
  return { units: 1, bytes: 3 };
}

export function utf8ByteLength(text: string): number {
  let bytes = 0;
  for (let i = 0; i < text.length; ) {
    const step = utf8CharStep(text, i);
    bytes += step.bytes;
    i += step.units;
  }
  return bytes;
}

function hasControlChars(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code < 0x20 || (code >= 0x7f && code <= 0x9f)) return true;
  }
  return false;
}

function isValidChannelIdentifier(value: string): boolean {
  return (
    value.length > 0 &&
    utf8ByteLength(value) <= TELEGRAM_MAX_IDENTIFIER_UTF8_BYTES &&
    !hasControlChars(value)
  );
}

const TELEGRAM_BOT_TOKEN_RE = /^\d{1,20}:[A-Za-z0-9_-]{16,256}$/;

/**
 * Validate and normalize a Telegram Bot API token (<bot_id>:<secret>).
 * Never echoes the raw token in thrown error messages.
 */
export function normalizeTelegramBotToken(raw: unknown): string {
  if (typeof raw !== 'string') {
    throw new TelegramProtocolError('invalid_token', 'Telegram bot token is required');
  }
  const trimmed = raw.trim();
  if (
    trimmed.length === 0 ||
    trimmed.length > 512 ||
    hasControlChars(trimmed) ||
    !TELEGRAM_BOT_TOKEN_RE.test(trimmed)
  ) {
    throw new TelegramProtocolError('invalid_token', 'Telegram bot token format is invalid');
  }
  return trimmed;
}

export function normalizeChatScope(raw: unknown): TelegramChatScope {
  return raw === 'private_and_mentions' ? 'private_and_mentions' : 'private';
}

const RFC1035_DNS_RE =
  /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)+$/;

const BLOCKED_INTERNAL_TLDS = new Set([
  'local',
  'localhost',
  'internal',
  'lan',
  'home',
  'arpa',
  'corp',
  'intranet',
  'localdomain',
  'invalid',
  'example',
  'test',
]);

function isLoopbackHost(hostname: string): boolean {
  return hostname === '127.0.0.1' || hostname === 'localhost' || hostname === '[::1]';
}

function isValidPublicDnsHostname(hostname: string): boolean {
  if (hostname.length === 0 || hostname.length > 253) return false;
  if (!RFC1035_DNS_RE.test(hostname)) return false;
  const lastDot = hostname.lastIndexOf('.');
  if (lastDot === -1) return false;
  const tld = hostname.slice(lastDot + 1);
  if (!/^[a-z]{2,}$/.test(tld)) return false;
  if (BLOCKED_INTERNAL_TLDS.has(tld)) return false;
  if (
    hostname.endsWith('.local.host') ||
    hostname.endsWith('.nip.io') ||
    hostname.endsWith('.sslip.io')
  ) {
    return false;
  }
  return true;
}

interface ParsedUrl {
  protocol: string;
  hostname: string;
  port: string;
  origin: string;
  pathname: string;
}

/**
 * Pure URL parser (works identically in V8 plugin VM and Node without ambient URL).
 */
function parseHttpUrl(raw: string): ParsedUrl {
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > 2048 || hasControlChars(trimmed) || /[\s\\?#]/.test(trimmed)) {
    throw new TelegramProtocolError('invalid_endpoint', 'invalid Telegram API base URL');
  }
  const match = /^(https?):\/\/([^/?#]+)([^?#]*)$/i.exec(trimmed);
  if (!match) {
    throw new TelegramProtocolError('invalid_endpoint', 'invalid Telegram API base URL');
  }
  const protocol = match[1]!.toLowerCase();
  const authority = match[2]!;
  const pathname = match[3] || '/';
  if (authority.includes('@') || authority.includes('%')) {
    throw new TelegramProtocolError(
      'invalid_endpoint',
      'Telegram API base URL must not contain credentials or percent-encoded host',
    );
  }
  if (
    /(?:^|\/)\.\.(?:\/|$)/.test(pathname) ||
    pathname.includes('%') ||
    pathname.includes(':') ||
    /(?:^|\/)bot(?:\/|\d|$)/i.test(pathname)
  ) {
    throw new TelegramProtocolError('invalid_endpoint', 'invalid path in Telegram API base URL');
  }

  let hostname = authority;
  let port = '';
  if (authority.startsWith('[')) {
    const end = authority.indexOf(']');
    if (end === -1) {
      throw new TelegramProtocolError(
        'invalid_endpoint',
        'invalid IPv6 host in Telegram API base URL',
      );
    }
    hostname = authority.slice(0, end + 1);
    const rest = authority.slice(end + 1);
    if (rest.startsWith(':')) port = rest.slice(1);
    else if (rest.length > 0) {
      throw new TelegramProtocolError('invalid_endpoint', 'invalid authority in Telegram API URL');
    }
  } else {
    const firstColon = authority.indexOf(':');
    const lastColon = authority.lastIndexOf(':');
    if (firstColon !== lastColon) {
      throw new TelegramProtocolError('invalid_endpoint', 'invalid authority in Telegram API URL');
    }
    if (lastColon !== -1) {
      hostname = authority.slice(0, lastColon);
      port = authority.slice(lastColon + 1);
    }
  }
  hostname = hostname.toLowerCase();
  if (!hostname) {
    throw new TelegramProtocolError('invalid_endpoint', 'missing hostname in Telegram API URL');
  }
  if (port && (!/^\d+$/.test(port) || Number(port) < 1 || Number(port) > 65535)) {
    throw new TelegramProtocolError('invalid_endpoint', 'invalid port in Telegram API URL');
  }
  const normalizedPort =
    (protocol === 'https' && port === '443') || (protocol === 'http' && port === '80') ? '' : port;
  const origin = `${protocol}://${hostname}${normalizedPort ? `:${normalizedPort}` : ''}`;
  return { protocol, hostname, port: normalizedPort, origin, pathname };
}

/**
 * Normalize and validate a Telegram Bot API base URL.
 * Defaults to https://api.telegram.org when blank.
 * Enforces HTTPS on public DNS hostnames (rejecting IP literals, loopback, private/internal
 * TLDs, and privileged ports other than 443) to prevent SSRF and unsafe schemes.
 * Allows loopback HTTP ONLY when explicitly enabled for isolated local tests.
 */
export function normalizeTelegramApiBaseUrl(
  raw?: string | null,
  options?: { allowLoopbackHttp?: boolean },
): string {
  if (typeof raw === 'string' && hasControlChars(raw)) {
    throw new TelegramProtocolError('invalid_endpoint', 'invalid Telegram API base URL');
  }
  const source = raw?.trim() ? raw.trim() : DEFAULT_TELEGRAM_API_BASE_URL;
  const parsed = parseHttpUrl(source);
  const isLoopback = isLoopbackHost(parsed.hostname);
  if (isLoopback) {
    if (!options?.allowLoopbackHttp) {
      throw new TelegramProtocolError(
        'invalid_endpoint',
        'Telegram API base URL must not target loopback',
      );
    }
    const cleanPath = parsed.pathname.replace(/\/+$/, '');
    return `${parsed.origin}${cleanPath}`;
  }
  if (parsed.protocol !== 'https') {
    throw new TelegramProtocolError('invalid_endpoint', 'Telegram API base URL must use HTTPS');
  }
  if (!isValidPublicDnsHostname(parsed.hostname)) {
    throw new TelegramProtocolError(
      'invalid_endpoint',
      'Telegram API base URL must use a public HTTPS domain',
    );
  }
  if (parsed.port) {
    const portNum = Number(parsed.port);
    if (portNum < 1024) {
      throw new TelegramProtocolError(
        'invalid_endpoint',
        'Telegram API base URL must use port 443 or a non-privileged port',
      );
    }
  }
  const cleanPath = parsed.pathname.replace(/\/+$/, '');
  return `${parsed.origin}${cleanPath}`;
}

export function buildTelegramApiRequest(
  baseUrl: string,
  token: string,
  method: string,
  body: Record<string, unknown> = {},
): TelegramApiRequestSpec {
  if (!/^[A-Za-z][A-Za-z0-9_]{0,63}$/.test(method)) {
    throw new TelegramProtocolError('protocol', 'invalid Telegram Bot API method name');
  }
  const cleanBase = baseUrl.replace(/\/+$/, '');
  return {
    url: `${cleanBase}/bot${token}/${method}`,
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
    },
    body: JSON.stringify(body),
  };
}

function parseRetryAfterSeconds(
  envelope: Record<string, unknown> | null,
  headers?: Record<string, string>,
): number | null {
  if (envelope && isRecord(envelope.parameters)) {
    const raw = envelope.parameters.retry_after;
    if (typeof raw === 'number' && Number.isFinite(raw) && raw > 0) {
      return Math.min(TELEGRAM_MAX_RETRY_AFTER_SECONDS, Math.ceil(raw));
    }
  }
  if (headers) {
    for (const [k, v] of Object.entries(headers)) {
      if (k.toLowerCase() === 'retry-after') {
        const parsed = Number(v.trim());
        if (Number.isFinite(parsed) && parsed > 0) {
          return Math.min(TELEGRAM_MAX_RETRY_AFTER_SECONDS, Math.ceil(parsed));
        }
      }
    }
  }
  return null;
}

/**
 * Decode a Telegram Bot API HTTP response envelope ({ ok, result, error_code, description, parameters }).
 */
export function decodeTelegramApiResponse(
  status: number,
  body: string,
  headers?: Record<string, string>,
): unknown {
  let parsed: unknown = null;
  if (body.trim().length > 0) {
    try {
      parsed = JSON.parse(body);
    } catch {
      if (status >= 200 && status < 300) {
        throw new TelegramProtocolError('protocol', 'Telegram API returned invalid JSON', {
          code: status,
          retryable: true,
        });
      }
    }
  }

  const envelope = isRecord(parsed) ? parsed : null;
  if (envelope && envelope.ok === true) {
    return envelope.result;
  }

  const errorCode =
    envelope && typeof envelope.error_code === 'number' && Number.isInteger(envelope.error_code)
      ? envelope.error_code
      : status;
  const rawDescription =
    envelope && typeof envelope.description === 'string' && envelope.description.trim().length > 0
      ? envelope.description.trim()
      : `Telegram HTTP ${status}`;
  const description = redactDiagnostic(rawDescription);

  if (errorCode === 401 || status === 401) {
    throw new TelegramProtocolError('unauthorized', description, {
      code: 401,
      retryable: false,
    });
  }
  if (errorCode === 429 || status === 429) {
    const retryAfterSeconds = parseRetryAfterSeconds(envelope, headers);
    throw new TelegramProtocolError('rate_limited', description, {
      code: 429,
      retryable: true,
      retryAfterSeconds,
    });
  }
  if (errorCode === 409 || status === 409) {
    throw new TelegramProtocolError('conflict', description, {
      code: 409,
      retryable: true,
    });
  }
  if (status === 408 || status >= 500 || errorCode >= 500) {
    throw new TelegramProtocolError('http_error', description, {
      code: errorCode,
      retryable: true,
    });
  }
  if (envelope && envelope.ok === false) {
    throw new TelegramProtocolError('api_error', description, {
      code: errorCode,
      retryable: false,
    });
  }
  throw new TelegramProtocolError('protocol', description, {
    code: status,
    retryable: status === 0 || status >= 500,
  });
}

export function decodeGetMeResponse(result: unknown): TelegramBotIdentity {
  if (!isRecord(result)) {
    throw new TelegramProtocolError('protocol', 'Telegram getMe result must be an object');
  }
  const rawId = result.id;
  let botId = '';
  if (typeof rawId === 'number' && Number.isSafeInteger(rawId)) {
    botId = String(rawId);
  } else if (typeof rawId === 'string' && /^-?\d+$/.test(rawId.trim())) {
    botId = rawId.trim();
  }
  if (!botId) {
    throw new TelegramProtocolError('protocol', 'Telegram getMe result missing bot id');
  }
  const username =
    typeof result.username === 'string' && result.username.trim().length > 0
      ? result.username.trim()
      : null;
  const firstName =
    typeof result.first_name === 'string' && result.first_name.trim().length > 0
      ? result.first_name.trim()
      : (username ?? botId);
  return { botId, username, firstName };
}

/**
 * Truncate a UTF-16 string to at most maxBytes UTF-8 bytes without splitting
 * multi-byte code points or UTF-16 surrogate pairs.
 */
export function truncateUtf8Safe(
  text: string,
  maxBytes: number = TELEGRAM_MAX_INBOUND_UTF8_BYTES,
): string {
  if (maxBytes <= 0 || text.length === 0) return '';
  if (text.length * 3 <= maxBytes) return text;
  let bytes = 0;
  let i = 0;
  while (i < text.length) {
    const step = utf8CharStep(text, i);
    if (bytes + step.bytes > maxBytes) {
      return text.slice(0, i);
    }
    bytes += step.bytes;
    i += step.units;
  }
  return text;
}

const ATTACHMENT_FIELDS = [
  'photo',
  'document',
  'audio',
  'voice',
  'video',
  'video_note',
  'sticker',
  'animation',
  'location',
  'contact',
] as const;

function hasMessageAttachments(message: Record<string, unknown>): boolean {
  for (const field of ATTACHMENT_FIELDS) {
    const value = message[field];
    if (Array.isArray(value) ? value.length > 0 : value !== undefined && value !== null) {
      return true;
    }
  }
  return false;
}

function inferTelegramMediaKind(mimeType: string): TelegramMediaKind {
  const lower = mimeType.toLowerCase();
  if (lower.startsWith('image/')) return 'image';
  if (lower.startsWith('audio/')) return 'audio';
  if (lower.startsWith('video/')) return 'video';
  return 'file';
}

function safeFileName(raw: unknown, fallback: string): string {
  if (typeof raw !== 'string') return fallback;
  const trimmed = raw.trim().split(/[\\/]/).pop()?.trim();
  if (!trimmed || trimmed.length > 200 || hasControlChars(trimmed)) return fallback;
  return trimmed;
}

function safeMimeType(raw: unknown, fallback: string): string {
  if (typeof raw !== 'string') return fallback;
  const trimmed = raw.split(';')[0]?.trim().toLowerCase() ?? '';
  if (!trimmed || !trimmed.includes('/') || trimmed.length > 128 || hasControlChars(trimmed)) {
    return fallback;
  }
  return trimmed;
}

function extractTelegramInboundMedia(
  message: Record<string, unknown>,
  messageId: number,
): TelegramInboundMedia[] {
  const items: TelegramInboundMedia[] = [];
  if (Array.isArray(message.photo) && message.photo.length > 0) {
    const candidates = message.photo.filter(
      (entry): entry is Record<string, unknown> =>
        isRecord(entry) && typeof entry.file_id === 'string' && entry.file_id.trim().length > 0,
    );
    if (candidates.length > 0) {
      const withinCap = candidates.filter(
        (entry) =>
          typeof entry.file_size !== 'number' || entry.file_size <= TELEGRAM_MAX_MEDIA_BYTES,
      );
      const chosen = withinCap[withinCap.length - 1] ?? candidates[candidates.length - 1]!;
      items.push({
        fileId: (chosen.file_id as string).trim(),
        name: `photo_${messageId}.jpg`,
        mimeType: 'image/jpeg',
        ...(typeof chosen.file_size === 'number' && chosen.file_size >= 0
          ? { bytes: chosen.file_size }
          : {}),
        kind: 'image',
      });
    }
  }
  if (isRecord(message.voice) && typeof message.voice.file_id === 'string') {
    const mimeType = safeMimeType(message.voice.mime_type, 'audio/ogg');
    items.push({
      fileId: message.voice.file_id.trim(),
      name: `voice_${messageId}.ogg`,
      mimeType,
      ...(typeof message.voice.file_size === 'number' ? { bytes: message.voice.file_size } : {}),
      kind: 'audio',
    });
  }
  if (isRecord(message.audio) && typeof message.audio.file_id === 'string') {
    const mimeType = safeMimeType(message.audio.mime_type, 'audio/mpeg');
    items.push({
      fileId: message.audio.file_id.trim(),
      name: safeFileName(message.audio.file_name, `audio_${messageId}.mp3`),
      mimeType,
      ...(typeof message.audio.file_size === 'number' ? { bytes: message.audio.file_size } : {}),
      kind: 'audio',
    });
  }
  if (isRecord(message.video) && typeof message.video.file_id === 'string') {
    const mimeType = safeMimeType(message.video.mime_type, 'video/mp4');
    items.push({
      fileId: message.video.file_id.trim(),
      name: safeFileName(message.video.file_name, `video_${messageId}.mp4`),
      mimeType,
      ...(typeof message.video.file_size === 'number' ? { bytes: message.video.file_size } : {}),
      kind: 'video',
    });
  }
  if (isRecord(message.video_note) && typeof message.video_note.file_id === 'string') {
    items.push({
      fileId: message.video_note.file_id.trim(),
      name: `video_note_${messageId}.mp4`,
      mimeType: 'video/mp4',
      ...(typeof message.video_note.file_size === 'number'
        ? { bytes: message.video_note.file_size }
        : {}),
      kind: 'video',
    });
  }
  if (isRecord(message.document) && typeof message.document.file_id === 'string') {
    const mimeType = safeMimeType(message.document.mime_type, 'application/octet-stream');
    items.push({
      fileId: message.document.file_id.trim(),
      name: safeFileName(message.document.file_name, `document_${messageId}`),
      mimeType,
      ...(typeof message.document.file_size === 'number'
        ? { bytes: message.document.file_size }
        : {}),
      kind: inferTelegramMediaKind(mimeType),
    });
  }
  return items;
}

function tryNumericId(raw: unknown): string | null {
  if (typeof raw === 'number' && Number.isSafeInteger(raw)) {
    return String(raw);
  }
  if (typeof raw === 'string' && /^-?\d+$/.test(raw.trim())) {
    return raw.trim();
  }
  return null;
}

function tryPositiveSafeInt(raw: unknown): number | null {
  if (typeof raw === 'number' && Number.isSafeInteger(raw) && raw > 0) {
    return raw;
  }
  return null;
}

function messageTargetsBot(
  message: Record<string, unknown>,
  rawText: string,
  botId: string | null | undefined,
  botUsername: string | null | undefined,
): boolean {
  // Direct reply to a message sent by this bot.
  if (botId && isRecord(message.reply_to_message) && isRecord(message.reply_to_message.from)) {
    const replyFromId = tryNumericId(message.reply_to_message.from.id);
    if (replyFromId && replyFromId === botId) {
      return true;
    }
  }

  if (!botUsername) return false;
  const expectedMention = `@${botUsername.toLowerCase()}`;
  const entities =
    typeof message.text === 'string'
      ? Array.isArray(message.entities)
        ? message.entities
        : []
      : Array.isArray(message.caption_entities)
        ? message.caption_entities
        : [];

  for (const entity of entities) {
    if (!isRecord(entity)) continue;
    const type = entity.type;
    const offset = entity.offset;
    const length = entity.length;
    if (
      typeof offset !== 'number' ||
      typeof length !== 'number' ||
      offset < 0 ||
      length <= 0 ||
      offset + length > rawText.length
    ) {
      continue;
    }
    const token = rawText.slice(offset, offset + length).toLowerCase();
    if (type === 'mention' && token === expectedMention) {
      return true;
    }
    if (type === 'bot_command' && token.endsWith(expectedMention)) {
      return true;
    }
  }

  // Fallback check when entities are omitted by a compatible server.
  if (entities.length === 0 && rawText.length > 0) {
    const escaped = botUsername.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const re = new RegExp(`(?:^|[^A-Za-z0-9_])@${escaped}(?:$|[^A-Za-z0-9_])`, 'i');
    if (re.test(rawText)) {
      return true;
    }
  }
  return false;
}

function stripLeadingBotMention(text: string, botUsername: string | null | undefined): string {
  if (!botUsername) return text;
  const escaped = botUsername.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const stripped = text.replace(new RegExp(`^\\s*@${escaped}(?:[:,]?\\s+)`, 'i'), '').trim();
  return stripped.length > 0 ? stripped : text;
}

export interface DecodeUpdatesOptions {
  chatScope: TelegramChatScope;
  botId?: string | null;
  botUsername?: string | null;
  previousOffset: number | null;
}

export function decodeGetUpdatesResponse(
  result: unknown,
  options: DecodeUpdatesOptions,
): TelegramPollBatch {
  if (!Array.isArray(result)) {
    throw new TelegramProtocolError('protocol', 'Telegram getUpdates result must be an array');
  }

  let nextOffset = options.previousOffset;
  const messages: TelegramInboundMessage[] = [];
  let skippedCount = 0;

  for (const entry of result) {
    if (!isRecord(entry)) {
      skippedCount += 1;
      continue;
    }
    const updateId = entry.update_id;
    if (typeof updateId !== 'number' || !Number.isSafeInteger(updateId) || updateId < 0) {
      skippedCount += 1;
      continue;
    }
    if (nextOffset === null || updateId + 1 > nextOffset) {
      nextOffset = updateId + 1;
    }

    const message = isRecord(entry.message) ? entry.message : null;
    if (!message) continue;

    const chat = isRecord(message.chat) ? message.chat : null;
    const from = isRecord(message.from) ? message.from : null;
    if (!chat || !from) {
      skippedCount += 1;
      continue;
    }
    if (from.is_bot === true) {
      continue;
    }

    const chatType = typeof chat.type === 'string' ? chat.type : '';
    const isPrivate = chatType === 'private';
    const isGroup = chatType === 'group' || chatType === 'supergroup';
    if (!isPrivate && !isGroup) {
      continue;
    }

    const rawText =
      typeof message.text === 'string'
        ? message.text
        : typeof message.caption === 'string'
          ? message.caption
          : '';

    if (isGroup) {
      if (options.chatScope !== 'private_and_mentions') {
        continue;
      }
      if (!messageTargetsBot(message, rawText, options.botId, options.botUsername)) {
        continue;
      }
    }

    const chatId = tryNumericId(chat.id);
    const senderId = tryNumericId(from.id);
    const messageId = tryPositiveSafeInt(message.message_id);
    if (
      !chatId ||
      !senderId ||
      messageId === null ||
      !isValidChannelIdentifier(chatId) ||
      !isValidChannelIdentifier(senderId)
    ) {
      skippedCount += 1;
      continue;
    }

    const hasAttachments = hasMessageAttachments(message);
    const media = extractTelegramInboundMedia(message, messageId);
    const cleanedText = isGroup ? stripLeadingBotMention(rawText, options.botUsername) : rawText;
    let normalizedText = truncateUtf8Safe(cleanedText, TELEGRAM_MAX_INBOUND_UTF8_BYTES);
    if (normalizedText.trim().length === 0) {
      if (!hasAttachments) continue;
      if (media.length === 0) {
        normalizedText = TELEGRAM_ATTACHMENT_PLACEHOLDER;
      }
    }

    const threadId = tryPositiveSafeInt(message.message_thread_id);
    const isTopic = message.is_topic_message === true && threadId !== null;
    const conversationId = isTopic ? `${chatId}:topic:${threadId}` : chatId;
    const externalMessageId = `u${updateId}:m${messageId}`;
    if (!isValidChannelIdentifier(conversationId) || !isValidChannelIdentifier(externalMessageId)) {
      skippedCount += 1;
      continue;
    }

    const replyTarget: TelegramReplyTarget = {
      kind: 'telegram',
      chatId,
      chatType: isPrivate ? 'private' : chatType === 'supergroup' ? 'supergroup' : 'group',
      messageId,
    };
    if (isGroup) {
      replyTarget.replyToMessageId = messageId;
    }
    if (isTopic && threadId !== null) {
      replyTarget.messageThreadId = threadId;
    }

    if (utf8ByteLength(JSON.stringify(replyTarget)) > TELEGRAM_MAX_REPLY_TARGET_UTF8_BYTES) {
      skippedCount += 1;
      continue;
    }

    messages.push({
      updateId,
      conversationId,
      senderId,
      externalMessageId,
      text: normalizedText,
      hasAttachments,
      ...(media.length > 0 ? { media } : {}),
      replyTarget,
    });
  }

  return { nextOffset, messages, skippedCount };
}

export function parseReplyTarget(raw: unknown): TelegramReplyTarget | null {
  if (!isRecord(raw)) return null;
  const chatId =
    typeof raw.chatId === 'string'
      ? raw.chatId.trim()
      : typeof raw.chatId === 'number' && Number.isSafeInteger(raw.chatId)
        ? String(raw.chatId)
        : '';
  if (!chatId || !isValidChannelIdentifier(chatId)) return null;
  const target: TelegramReplyTarget = {
    kind: 'telegram',
    chatId,
  };
  if (raw.chatType === 'private' || raw.chatType === 'group' || raw.chatType === 'supergroup') {
    target.chatType = raw.chatType;
  }
  const messageId = tryPositiveSafeInt(raw.messageId);
  if (messageId !== null) {
    target.messageId = messageId;
  }
  const replyTo = tryPositiveSafeInt(raw.replyToMessageId);
  if (replyTo !== null) {
    target.replyToMessageId = replyTo;
  }
  const threadId = tryPositiveSafeInt(raw.messageThreadId);
  if (threadId !== null) {
    target.messageThreadId = threadId;
  }
  return target;
}

export function buildSendMessageBody(
  target: TelegramReplyTarget,
  text: string,
  options?: { omitReplyTo?: boolean },
): Record<string, unknown> {
  if (!target.chatId) {
    throw new TelegramProtocolError('invalid_target', 'missing Telegram chatId in reply target');
  }
  if (text.length === 0 || text.length > TELEGRAM_MAX_TEXT_LENGTH) {
    throw new TelegramProtocolError('protocol', 'Telegram message text exceeds 4096-char limit');
  }
  const body: Record<string, unknown> = {
    chat_id: target.chatId,
    text,
  };
  if (target.messageThreadId !== undefined) {
    body.message_thread_id = target.messageThreadId;
  }
  if (!options?.omitReplyTo && target.replyToMessageId !== undefined) {
    body.reply_to_message_id = target.replyToMessageId;
    body.allow_sending_without_reply = true;
  }
  return body;
}

const utf8Encoder = new TextEncoder();

export function bytesToBase64(bytes: Uint8Array): string {
  if (bytes.length === 0) return '';
  const chunks: string[] = [];
  for (let i = 0; i < bytes.length; i += 0x8000) {
    chunks.push(String.fromCharCode(...bytes.subarray(i, i + 0x8000)));
  }
  return btoa(chunks.join(''));
}

export function base64ToBytes(encoded: string): Uint8Array {
  const binary = atob(encoded);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

export function buildTelegramFileDownloadUrl(
  baseUrl: string,
  token: string,
  filePath: string,
): string {
  const normalized = filePath.trim().replace(/^\/+/, '');
  if (!normalized || normalized.includes('..') || hasControlChars(normalized)) {
    throw new TelegramProtocolError('protocol', 'invalid Telegram file_path');
  }
  const cleanBase = baseUrl.replace(/\/+$/, '');
  return `${cleanBase}/file/bot${token}/${normalized}`;
}

export function selectTelegramOutboundMediaMethod(
  kind: TelegramMediaKind,
  mimeType: string,
  byteLength: number,
): {
  method: 'sendPhoto' | 'sendVoice' | 'sendAudio' | 'sendVideo' | 'sendDocument';
  field: string;
} {
  const lower = mimeType.toLowerCase();
  if (
    kind === 'image' &&
    byteLength <= TELEGRAM_MAX_PHOTO_BYTES &&
    lower !== 'image/gif' &&
    lower !== 'image/svg+xml'
  ) {
    return { method: 'sendPhoto', field: 'photo' };
  }
  if (kind === 'audio' && (lower === 'audio/ogg' || lower === 'audio/opus')) {
    return { method: 'sendVoice', field: 'voice' };
  }
  if (kind === 'audio') {
    return { method: 'sendAudio', field: 'audio' };
  }
  if (kind === 'video') {
    return { method: 'sendVideo', field: 'video' };
  }
  return { method: 'sendDocument', field: 'document' };
}

export function buildTelegramMultipartRequest(
  baseUrl: string,
  token: string,
  method: 'sendPhoto' | 'sendVoice' | 'sendAudio' | 'sendVideo' | 'sendDocument',
  fields: Record<string, string>,
  file: { field: string; name: string; mimeType: string; bytes: Uint8Array },
): {
  url: string;
  method: 'POST';
  headers: Record<string, string>;
  body: string;
  bodyBinary: true;
} {
  const boundary = `----MakaTelegramBoundary${crypto.randomUUID().replace(/-/g, '')}`;
  const parts: Uint8Array[] = [];
  const pushStr = (s: string) => parts.push(utf8Encoder.encode(s));

  for (const [key, value] of Object.entries(fields)) {
    pushStr(`--${boundary}\r\nContent-Disposition: form-data; name="${key}"\r\n\r\n${value}\r\n`);
  }
  const safeName = file.name.replace(/["\r\n]/g, '_');
  const safeMime = file.mimeType.replace(/[\r\n]/g, '');
  pushStr(
    `--${boundary}\r\nContent-Disposition: form-data; name="${file.field}"; filename="${safeName}"\r\nContent-Type: ${safeMime}\r\n\r\n`,
  );
  parts.push(file.bytes);
  pushStr(`\r\n--${boundary}--\r\n`);

  let total = 0;
  for (const part of parts) total += part.byteLength;
  const merged = new Uint8Array(total);
  let offset = 0;
  for (const part of parts) {
    merged.set(part, offset);
    offset += part.byteLength;
  }
  const cleanBase = baseUrl.replace(/\/+$/, '');
  return {
    url: `${cleanBase}/bot${token}/${method}`,
    method: 'POST',
    headers: {
      'Content-Type': `multipart/form-data; boundary=${boundary}`,
    },
    body: bytesToBase64(merged),
    bodyBinary: true,
  };
}

export const TELEGRAM_ACK_REACTION_EMOJI = '👀';

export function buildSendChatActionBody(target: TelegramReplyTarget): Record<string, unknown> {
  if (!target.chatId) {
    throw new TelegramProtocolError('invalid_target', 'missing Telegram chatId in reply target');
  }
  const body: Record<string, unknown> = {
    chat_id: target.chatId,
    action: 'typing',
  };
  if (target.messageThreadId !== undefined) {
    body.message_thread_id = target.messageThreadId;
  }
  return body;
}

export function buildSetMessageReactionBody(
  target: TelegramReplyTarget,
  messageId: number,
  emoji: string | null,
): Record<string, unknown> {
  if (!target.chatId) {
    throw new TelegramProtocolError('invalid_target', 'missing Telegram chatId in reply target');
  }
  if (!Number.isSafeInteger(messageId) || messageId <= 0) {
    throw new TelegramProtocolError('invalid_target', 'missing Telegram messageId for reaction');
  }
  return {
    chat_id: target.chatId,
    message_id: messageId,
    reaction: emoji ? [{ type: 'emoji', emoji }] : [],
  };
}

export function isReplyNotFoundError(error: unknown): boolean {
  if (!(error instanceof TelegramProtocolError)) return false;
  if (error.code !== 400) return false;
  const lower = error.message.toLowerCase();
  return (
    lower.includes('reply message not found') ||
    lower.includes('message to be replied not found') ||
    lower.includes('replied message not found')
  );
}

/**
 * Split long outbound replies into bounded chunks under Telegram's 4096-char limit.
 * Prefers paragraph/newline/space boundaries, never splits UTF-16 surrogate pairs,
 * and omits whitespace-only trailing fragments that Telegram rejects.
 */
export function splitOutboundText(
  text: string,
  maxLength: number = TELEGRAM_MAX_TEXT_LENGTH,
): string[] {
  const limit = Math.max(16, Math.min(maxLength, TELEGRAM_MAX_TEXT_LENGTH));
  if (text.trim().length === 0) return [];
  if (text.length <= limit) return [text];

  const chunks: string[] = [];
  let offset = 0;
  while (offset < text.length) {
    if (text.length - offset <= limit) {
      const tail = text.slice(offset);
      if (tail.trim().length > 0) {
        chunks.push(tail);
      }
      break;
    }
    let end = offset + limit;
    // Never split a UTF-16 surrogate pair in half.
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
    let nextEnd = cut > offset ? cut : end;
    // Guard against splitting surrogate pairs even if custom boundary math shifted.
    if (nextEnd > offset && nextEnd < text.length) {
      const prevCode = text.charCodeAt(nextEnd - 1);
      if (prevCode >= 0xd800 && prevCode <= 0xdbff) {
        nextEnd -= 1;
      }
    }
    const piece = text.slice(offset, nextEnd);
    if (piece.trim().length > 0) {
      chunks.push(piece);
    }
    offset = nextEnd;
  }
  return chunks;
}

export function serializeVaultCredential(creds: TelegramBotCredentials): string {
  return JSON.stringify({
    v: 1,
    token: creds.token,
  });
}

export function parseVaultCredential(
  raw: string | null | undefined,
): TelegramBotCredentials | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  try {
    const parsed: unknown = JSON.parse(trimmed);
    if (isRecord(parsed) && typeof parsed.token === 'string') {
      const token = normalizeTelegramBotToken(parsed.token);
      return { token };
    }
  } catch {
    // Allow raw token fallback if stored directly.
    try {
      const token = normalizeTelegramBotToken(trimmed);
      return { token };
    } catch {
      return null;
    }
  }
  return null;
}

const REDACT_SECRET_KEYS =
  'token|bot_token|botToken|access_token|accessToken|refresh_token|refreshToken|secret|api_key|apiKey|password|passwd';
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
 * Strip Telegram /bot<token> segments, raw bot tokens, Bearer tokens, URL query values,
 * JSON secrets, and key=value secrets before diagnostics leave the Host.
 */
export function redactDiagnostic(input: string, maxLen = 240): string {
  const cleaned = input
    .replace(/\/bot[^/\s?#)'"`]+/gi, '/bot[redacted]')
    .replace(/\b\d{1,20}:[A-Za-z0-9_-]{16,}\b/g, '[redacted-token]')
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
