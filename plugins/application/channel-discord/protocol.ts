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

import { DEFAULT_DISCORD_API_BASE_URL, type DiscordChatScope } from './contract.js';

export const DISCORD_GATEWAY_VERSION = 10 as const;
export const DISCORD_MAX_MESSAGE_LENGTH = 2000 as const;
export const DISCORD_MAX_IDENTIFIER_UTF8_BYTES = 512 as const;
export const DISCORD_USER_AGENT = 'DiscordBot (https://github.com/apache/maka, 1.0)' as const;

const TRUSTED_DISCORD_GATEWAY_DOMAINS = ['discord.gg', 'discord.com'] as const;
const RESERVED_LOCAL_SUFFIXES = [
  '.localhost',
  '.local',
  '.internal',
  '.home.arpa',
  '.lan',
  '.localdomain',
  '.arpa',
] as const;

/** Discord Gateway Intent bitflags. */
export const DISCORD_INTENTS = {
  GUILDS: 1 << 0,
  GUILD_MESSAGES: 1 << 9,
  DIRECT_MESSAGES: 1 << 12,
  MESSAGE_CONTENT: 1 << 15,
} as const;

/** Discord Gateway v10 opcodes. */
export const DISCORD_OP = {
  DISPATCH: 0,
  HEARTBEAT: 1,
  IDENTIFY: 2,
  RESUME: 6,
  RECONNECT: 7,
  INVALID_SESSION: 9,
  HELLO: 10,
  HEARTBEAT_ACK: 11,
} as const;

/** Gateway close codes where reconnecting would only cause a reconnect storm. */
export const DISCORD_FATAL_CLOSE_CODES = new Set<number>([
  4004, // Authentication failed
  4010, // Invalid shard
  4011, // Sharding required
  4012, // Invalid API version
  4013, // Invalid intent(s)
  4014, // Disallowed intent(s)
]);

/** Non-fatal close codes that invalidate the current Gateway session (must re-IDENTIFY). */
export const DISCORD_NON_RESUMABLE_CLOSE_CODES = new Set<number>([
  4007, // Invalid seq
  4009, // Session timed out
]);

export type DiscordErrorKind =
  | 'invalid_endpoint'
  | 'invalid_token'
  | 'unauthorized'
  | 'forbidden'
  | 'rate_limited'
  | 'http_error'
  | 'protocol';

export class DiscordProtocolError extends Error {
  readonly kind: DiscordErrorKind;

  constructor(kind: DiscordErrorKind, message: string) {
    super(message);
    this.name = 'DiscordProtocolError';
    this.kind = kind;
  }
}

export interface ParsedDiscordConfig {
  label: string;
  apiBaseUrl: string;
  chatScope: DiscordChatScope;
}

export interface DiscordReplyTarget {
  channelId: string;
  guildId: string | null;
  messageId: string | null;
}

export interface DiscordUserProfile {
  botId: string;
  username: string;
  globalName: string | null;
  discriminator: string | null;
}

export interface DiscordGatewayPayload {
  op: number;
  d: unknown;
  s: number | null;
  t: string | null;
}

export interface DiscordReadyData {
  botUserId: string;
  username: string;
  sessionId: string;
  resumeGatewayUrl: string | null;
}

export interface DiscordInboundMessage {
  conversationId: string;
  senderId: string;
  externalMessageId: string;
  text: string;
  replyTarget: DiscordReplyTarget;
}

export type MessageCreateParseResult =
  | { kind: 'message'; message: DiscordInboundMessage }
  | {
      kind: 'ignored';
      reason:
        | 'invalid_payload'
        | 'bot_author'
        | 'self_author'
        | 'webhook'
        | 'system_message'
        | 'guild_not_enabled'
        | 'not_mentioned'
        | 'empty_content';
    };

export interface DiscordRequestSpec {
  url: string;
  method: 'GET' | 'POST' | 'PUT' | 'DELETE';
  headers: Record<string, string>;
  body: string | null;
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === 'object' && !Array.isArray(value);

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
    if (code < 0x20 || (code >= 0x7f && code <= 0x9f)) return true;
  }
  return false;
}

function isValidChannelIdentifier(value: string): boolean {
  return (
    value.length > 0 &&
    utf8ByteLength(value) <= DISCORD_MAX_IDENTIFIER_UTF8_BYTES &&
    !hasControlChars(value)
  );
}

const RFC1035_DNS_RE =
  /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)+$/;

function isLoopbackHost(hostname: string): boolean {
  const lower = hostname.toLowerCase();
  return lower === '127.0.0.1' || lower === 'localhost' || lower === '[::1]';
}

function isSubdomainOrExact(hostname: string, suffix: string): boolean {
  const lower = hostname.toLowerCase();
  const expected = suffix.toLowerCase();
  return lower === expected || lower.endsWith(`.${expected}`);
}

function isTrustedDiscordGatewayHost(hostname: string): boolean {
  return TRUSTED_DISCORD_GATEWAY_DOMAINS.some((domain) => isSubdomainOrExact(hostname, domain));
}

function isValidDnsHostname(hostname: string): boolean {
  const lower = hostname.toLowerCase();
  if (lower.length === 0 || lower.length > 253) return false;
  if (lower === 'localhost') return false;
  if (RESERVED_LOCAL_SUFFIXES.some((suffix) => lower.endsWith(suffix))) return false;
  if (!RFC1035_DNS_RE.test(lower)) return false;
  const lastDot = lower.lastIndexOf('.');
  const tld = lower.slice(lastDot + 1);
  return /^[a-z]{2,}$/.test(tld);
}

interface ParsedUrl {
  protocol: string;
  hostname: string;
  port: string;
  origin: string;
  pathname: string;
}

function effectivePort(parsed: ParsedUrl): string {
  if (parsed.port) return parsed.port;
  return parsed.protocol === 'http' || parsed.protocol === 'ws' ? '80' : '443';
}

/**
 * Pure URL parser compatible with both Host-JS V8 realms and Node.js without
 * relying on ambient WHATWG URL availability.
 */
function parseUrl(raw: string, allowedSchemes: readonly string[], allowQuery: boolean): ParsedUrl {
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > 2048 || hasControlChars(trimmed) || /[\s\\]/.test(trimmed)) {
    throw new DiscordProtocolError('invalid_endpoint', 'invalid_discord_url');
  }
  const match = allowQuery
    ? /^([a-z][a-z0-9+.-]*):\/\/([^/?#]+)([^?#]*)(?:\?([^#]*))?$/i.exec(trimmed)
    : /^([a-z][a-z0-9+.-]*):\/\/([^/?#]+)([^?#]*)$/i.exec(trimmed);
  if (!match) {
    throw new DiscordProtocolError('invalid_endpoint', 'invalid_discord_url');
  }
  const protocol = match[1]!.toLowerCase();
  if (!allowedSchemes.includes(protocol)) {
    throw new DiscordProtocolError('invalid_endpoint', 'discord_url_must_use_https');
  }
  const authority = match[2]!;
  const pathname = match[3] || '/';
  if (authority.includes('@') || authority.includes('%')) {
    throw new DiscordProtocolError('invalid_endpoint', 'discord_url_invalid_authority');
  }
  let hostname = authority;
  let port = '';
  if (authority.startsWith('[')) {
    const end = authority.indexOf(']');
    if (end === -1) {
      throw new DiscordProtocolError('invalid_endpoint', 'invalid_discord_url_host');
    }
    hostname = authority.slice(0, end + 1);
    const rest = authority.slice(end + 1);
    if (rest.startsWith(':')) {
      port = rest.slice(1);
    } else if (rest.length > 0) {
      throw new DiscordProtocolError('invalid_endpoint', 'invalid_discord_url_port');
    }
  } else {
    const colon = authority.lastIndexOf(':');
    if (colon !== -1) {
      hostname = authority.slice(0, colon);
      port = authority.slice(colon + 1);
    }
  }
  if (!hostname) {
    throw new DiscordProtocolError('invalid_endpoint', 'invalid_discord_url_host');
  }
  if (port) {
    if (!/^\d{1,5}$/.test(port)) {
      throw new DiscordProtocolError('invalid_endpoint', 'invalid_discord_url_port');
    }
    const portNum = Number(port);
    if (!Number.isInteger(portNum) || portNum < 1 || portNum > 65535) {
      throw new DiscordProtocolError('invalid_endpoint', 'invalid_discord_url_port');
    }
  }
  const lowerHost = hostname.toLowerCase();
  const origin = `${protocol}://${lowerHost}${port ? `:${port}` : ''}`;
  return { protocol, hostname: lowerHost, port, origin, pathname };
}

/**
 * Validate and normalize the Discord REST API base URL.
 * Strictly enforces `https://` and public DNS hostnames in production;
 * loopback `http://` is permitted only when explicitly enabled by tests.
 */
export function validateApiBaseUrl(
  raw?: string | null,
  options?: { allowLoopbackHttp?: boolean },
): string {
  const value =
    typeof raw === 'string' && raw.trim().length > 0 ? raw.trim() : DEFAULT_DISCORD_API_BASE_URL;
  const allowLoopback = options?.allowLoopbackHttp === true;
  const parsed = parseUrl(value, allowLoopback ? ['https', 'http'] : ['https'], false);
  if (parsed.protocol === 'http') {
    if (!allowLoopback || !isLoopbackHost(parsed.hostname)) {
      throw new DiscordProtocolError('invalid_endpoint', 'discord_api_url_must_use_https');
    }
  } else if (
    !isValidDnsHostname(parsed.hostname) &&
    !(allowLoopback && isLoopbackHost(parsed.hostname))
  ) {
    throw new DiscordProtocolError('invalid_endpoint', 'invalid_discord_api_host');
  }
  const cleanPath = parsed.pathname.replace(/\/+$/, '');
  return `${parsed.origin}${cleanPath}`;
}

/**
 * Validate a server-discovered Discord Gateway WebSocket URL against the configured
 * `apiBaseUrl` anchor and attach `?v=10&encoding=json`.
 *
 * Prevents cross-origin token exfiltration: outside loopback test mode, only accepts
 * `wss://` on official Discord domains (`discord.gg` / `*.discord.gg` / `discord.com` /
 * `*.discord.com` on default port 443) or matching the exact host and port of `apiBaseUrl`.
 */
export function buildGatewayWsUrl(
  raw: string,
  apiBaseUrl: string = DEFAULT_DISCORD_API_BASE_URL,
  options?: { allowLoopbackWs?: boolean },
): string {
  const allowLoopback = options?.allowLoopbackWs === true;
  const normalizedApi = validateApiBaseUrl(apiBaseUrl, { allowLoopbackHttp: allowLoopback });
  const apiParsed = parseUrl(normalizedApi, allowLoopback ? ['https', 'http'] : ['https'], false);
  const parsed = parseUrl(raw, allowLoopback ? ['wss', 'ws'] : ['wss'], true);

  const trustedLoopback =
    allowLoopback &&
    isLoopbackHost(parsed.hostname) &&
    isLoopbackHost(apiParsed.hostname) &&
    parsed.hostname === apiParsed.hostname;
  const trustedDiscord =
    parsed.protocol === 'wss' &&
    !parsed.port &&
    isValidDnsHostname(parsed.hostname) &&
    isTrustedDiscordGatewayHost(parsed.hostname);
  const sameAnchorHost =
    parsed.protocol === 'wss' &&
    isValidDnsHostname(parsed.hostname) &&
    parsed.hostname === apiParsed.hostname &&
    effectivePort(parsed) === effectivePort(apiParsed);

  if (!trustedLoopback && !trustedDiscord && !sameAnchorHost) {
    throw new DiscordProtocolError('invalid_endpoint', 'untrusted_discord_gateway_url');
  }
  const cleanPath = parsed.pathname === '/' ? '/' : parsed.pathname.replace(/\/+$/, '');
  return `${parsed.origin}${cleanPath}?v=${DISCORD_GATEWAY_VERSION}&encoding=json`;
}

/**
 * Validate and normalize a Discord Bot Token.
 * Strips an accidental single leading "Bot " prefix, then rejects empty values,
 * whitespace, or control characters.
 */
export function validateBotToken(raw: string): string {
  if (typeof raw !== 'string') {
    throw new DiscordProtocolError('invalid_token', 'discord_bot_token_required');
  }
  let token = raw.trim();
  if (/^Bot\s+/i.test(token)) {
    token = token.replace(/^Bot\s+/i, '').trim();
  }
  if (!token || token.length > 512 || hasControlChars(token) || /\s/.test(token)) {
    throw new DiscordProtocolError('invalid_token', 'discord_bot_token_invalid');
  }
  return token;
}

/** Serialize a validated Bot Token for Vault storage via `settings.channelSave` secret attachment. */
export function serializeCredential(raw: string): string {
  return validateBotToken(raw);
}

/**
 * Compute Discord Gateway intents bitmask for the configured chat scope.
 * Both DMs and direct @Bot mentions in server channels receive message content
 * in Discord Gateway v10 without requesting the privileged MESSAGE_CONTENT intent.
 * - `dm`: DIRECT_MESSAGES.
 * - `dm_and_mentions`: GUILDS | GUILD_MESSAGES | DIRECT_MESSAGES.
 */
export function intentsForChatScope(scope: DiscordChatScope): number {
  if (scope === 'dm_and_mentions') {
    return (
      DISCORD_INTENTS.GUILDS | DISCORD_INTENTS.GUILD_MESSAGES | DISCORD_INTENTS.DIRECT_MESSAGES
    );
  }
  return DISCORD_INTENTS.DIRECT_MESSAGES;
}

export function normalizeChatScope(raw: unknown): DiscordChatScope {
  return raw === 'dm_and_mentions' ? 'dm_and_mentions' : 'dm';
}

export function parseAccountConfig(
  raw: unknown,
  options?: { allowLoopbackHttp?: boolean },
): ParsedDiscordConfig {
  const obj = isRecord(raw) ? raw : {};
  const label = typeof obj.label === 'string' ? obj.label.trim().slice(0, 120) : '';
  const apiBaseUrl = validateApiBaseUrl(
    typeof obj.apiBaseUrl === 'string' ? obj.apiBaseUrl : null,
    options,
  );
  const chatScope = normalizeChatScope(obj.chatScope);
  return { label, apiBaseUrl, chatScope };
}

/**
 * Redact Discord Bot Tokens, Authorization headers, and control characters from
 * diagnostics before reporting status or errors.
 */
export function redactDiagnostic(message: string, secrets?: readonly string[]): string {
  let out = typeof message === 'string' ? message : '';
  if (secrets) {
    for (const secret of secrets) {
      if (secret && secret.length >= 6) {
        out = out.split(secret).join('[redacted]');
      }
    }
  }
  out = out.replace(/\b(Bot|Bearer)\s+[A-Za-z0-9._-]{8,}/gi, '$1 [redacted]');
  out = out.replace(/[A-Za-z0-9_-]{18,}\.[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]{18,}/g, '[redacted]');
  let cleaned = '';
  for (let i = 0; i < out.length; i += 1) {
    const code = out.charCodeAt(i);
    if (code >= 0x20 && (code < 0x7f || code > 0x9f)) {
      cleaned += out[i]!;
    } else {
      cleaned += ' ';
    }
  }
  return cleaned.replace(/\s+/g, ' ').trim().slice(0, 240);
}

export function isFatalGatewayCloseCode(code: number | null | undefined): boolean {
  return typeof code === 'number' && DISCORD_FATAL_CLOSE_CODES.has(code);
}

export function isNonResumableGatewayCloseCode(code: number | null | undefined): boolean {
  return typeof code === 'number' && DISCORD_NON_RESUMABLE_CLOSE_CODES.has(code);
}

export function describeFatalGatewayCloseCode(code: number): string {
  switch (code) {
    case 4004:
      return 'Discord Gateway closed (4004): Authentication failed. Check your Bot Token.';
    case 4010:
      return 'Discord Gateway closed (4010): Invalid shard configuration.';
    case 4011:
      return 'Discord Gateway closed (4011): Sharding required for this bot.';
    case 4012:
      return 'Discord Gateway closed (4012): Invalid Gateway API version.';
    case 4013:
      return 'Discord Gateway closed (4013): Invalid Gateway intents.';
    case 4014:
      return 'Discord Gateway closed (4014): Disallowed intent. Check your bot Gateway intents in Discord Developer Portal.';
    default:
      return `Discord Gateway closed with fatal code ${code}.`;
  }
}

function authHeaders(token: string, jsonBody: boolean): Record<string, string> {
  const headers: Record<string, string> = {
    Authorization: `Bot ${token}`,
    Accept: 'application/json',
    'User-Agent': DISCORD_USER_AGENT,
  };
  if (jsonBody) {
    headers['Content-Type'] = 'application/json';
  }
  return headers;
}

export function buildGetCurrentUserRequest(apiBaseUrl: string, token: string): DiscordRequestSpec {
  return {
    url: `${apiBaseUrl}/users/@me`,
    method: 'GET',
    headers: authHeaders(token, false),
    body: null,
  };
}

export function buildGetGatewayBotRequest(apiBaseUrl: string, token: string): DiscordRequestSpec {
  return {
    url: `${apiBaseUrl}/gateway/bot`,
    method: 'GET',
    headers: authHeaders(token, false),
    body: null,
  };
}

export function buildTypingRequest(
  apiBaseUrl: string,
  token: string,
  channelId: string,
): DiscordRequestSpec {
  return {
    url: `${apiBaseUrl}/channels/${encodeURIComponent(channelId)}/typing`,
    method: 'POST',
    headers: authHeaders(token, false),
    body: null,
  };
}

export function buildCreateMessageRequest(
  apiBaseUrl: string,
  token: string,
  target: DiscordReplyTarget,
  content: string,
  options?: { includeReference?: boolean },
): DiscordRequestSpec {
  const payload: Record<string, unknown> = {
    content,
    allowed_mentions: { replied_user: false },
  };
  if (options?.includeReference !== false && target.messageId) {
    payload.message_reference = {
      message_id: target.messageId,
      fail_if_not_exists: false,
    };
  }
  return {
    url: `${apiBaseUrl}/channels/${encodeURIComponent(target.channelId)}/messages`,
    method: 'POST',
    headers: authHeaders(token, true),
    body: JSON.stringify(payload),
  };
}

export const DISCORD_ACK_REACTION_EMOJI = '%F0%9F%91%80';

export function buildAddReactionRequest(
  apiBaseUrl: string,
  token: string,
  target: DiscordReplyTarget,
  encodedEmoji: string = DISCORD_ACK_REACTION_EMOJI,
): DiscordRequestSpec | null {
  if (!target.messageId) return null;
  return {
    url: `${apiBaseUrl}/channels/${encodeURIComponent(target.channelId)}/messages/${encodeURIComponent(target.messageId)}/reactions/${encodedEmoji}/@me`,
    method: 'PUT',
    headers: authHeaders(token, false),
    body: null,
  };
}

export function buildRemoveOwnReactionRequest(
  apiBaseUrl: string,
  token: string,
  target: DiscordReplyTarget,
  encodedEmoji: string = DISCORD_ACK_REACTION_EMOJI,
): DiscordRequestSpec | null {
  if (!target.messageId) return null;
  return {
    url: `${apiBaseUrl}/channels/${encodeURIComponent(target.channelId)}/messages/${encodeURIComponent(target.messageId)}/reactions/${encodedEmoji}/@me`,
    method: 'DELETE',
    headers: authHeaders(token, false),
    body: null,
  };
}

export function parseCurrentUserResponse(json: unknown): DiscordUserProfile {
  if (!isRecord(json)) {
    throw new DiscordProtocolError('protocol', 'Discord /users/@me response is not an object');
  }
  const botId = typeof json.id === 'string' && json.id.trim() ? json.id.trim() : null;
  const username =
    typeof json.username === 'string' && json.username.trim() ? json.username.trim() : null;
  if (!botId || !username) {
    throw new DiscordProtocolError('protocol', 'Discord /users/@me missing id or username');
  }
  const globalName =
    typeof json.global_name === 'string' && json.global_name.trim()
      ? json.global_name.trim()
      : null;
  const discriminator =
    typeof json.discriminator === 'string' && json.discriminator !== '0'
      ? json.discriminator
      : null;
  return { botId, username, globalName, discriminator };
}

export function parseGatewayBotResponse(json: unknown): { url: string } {
  if (!isRecord(json) || typeof json.url !== 'string' || !json.url.trim()) {
    throw new DiscordProtocolError('protocol', 'Discord /gateway/bot response missing url');
  }
  return { url: json.url.trim() };
}

function headerCaseInsensitive(
  headers: Record<string, string> | undefined,
  name: string,
): string | undefined {
  if (!headers) return undefined;
  const target = name.toLowerCase();
  for (const [key, value] of Object.entries(headers)) {
    if (key.toLowerCase() === target) return value;
  }
  return undefined;
}

/**
 * Parse Discord HTTP 429 retry delay into bounded milliseconds.
 */
export function parseRetryAfterMs(
  headers: Record<string, string> | undefined,
  body: string | null | undefined,
  options?: { minMs?: number; maxMs?: number; fallbackMs?: number },
): number {
  const minMs = options?.minMs ?? 200;
  const maxMs = options?.maxMs ?? 60_000;
  const fallbackMs = options?.fallbackMs ?? 1_500;
  const clamp = (ms: number): number => Math.max(minMs, Math.min(maxMs, Math.ceil(ms)));

  if (typeof body === 'string' && body.trim().length > 0) {
    try {
      const parsed: unknown = JSON.parse(body);
      if (isRecord(parsed)) {
        if (
          typeof parsed.retry_after_ms === 'number' &&
          Number.isFinite(parsed.retry_after_ms) &&
          parsed.retry_after_ms > 0
        ) {
          return clamp(parsed.retry_after_ms);
        }
        if (
          typeof parsed.retry_after === 'number' &&
          Number.isFinite(parsed.retry_after) &&
          parsed.retry_after > 0
        ) {
          return clamp(parsed.retry_after * 1000);
        }
      }
    } catch {
      // Fall through to HTTP header inspection.
    }
  }

  for (const headerName of ['retry-after', 'x-ratelimit-reset-after']) {
    const raw = headerCaseInsensitive(headers, headerName);
    if (raw) {
      const seconds = Number.parseFloat(raw.trim());
      if (Number.isFinite(seconds) && seconds > 0) {
        return clamp(seconds * 1000);
      }
    }
  }

  return clamp(fallbackMs);
}

export function buildHeartbeatPayload(lastSeq: number | null): { op: 1; d: number | null } {
  return { op: DISCORD_OP.HEARTBEAT, d: lastSeq };
}

export function buildIdentifyPayload(
  token: string,
  intents: number,
): {
  op: 2;
  d: {
    token: string;
    intents: number;
    properties: { os: string; browser: string; device: string };
  };
} {
  return {
    op: DISCORD_OP.IDENTIFY,
    d: {
      token,
      intents,
      properties: {
        os: 'maka',
        browser: 'maka-channel-discord',
        device: 'maka-channel-discord',
      },
    },
  };
}

export function buildResumePayload(
  token: string,
  sessionId: string,
  lastSeq: number | null,
): {
  op: 6;
  d: { token: string; session_id: string; seq: number | null };
} {
  return {
    op: DISCORD_OP.RESUME,
    d: {
      token,
      session_id: sessionId,
      seq: lastSeq,
    },
  };
}

export function parseGatewayPayload(rawText: string): DiscordGatewayPayload {
  let parsed: unknown;
  try {
    parsed = JSON.parse(rawText);
  } catch {
    throw new DiscordProtocolError('protocol', 'Discord Gateway sent invalid JSON');
  }
  if (!isRecord(parsed) || typeof parsed.op !== 'number' || !Number.isInteger(parsed.op)) {
    throw new DiscordProtocolError('protocol', 'Discord Gateway payload missing numeric op');
  }
  const s = typeof parsed.s === 'number' && Number.isSafeInteger(parsed.s) ? parsed.s : null;
  const t = typeof parsed.t === 'string' ? parsed.t : null;
  return { op: parsed.op, d: parsed.d, s, t };
}

export function parseHelloPayload(d: unknown): { heartbeatIntervalMs: number } {
  if (
    !isRecord(d) ||
    typeof d.heartbeat_interval !== 'number' ||
    !Number.isFinite(d.heartbeat_interval) ||
    d.heartbeat_interval < 10
  ) {
    throw new DiscordProtocolError('protocol', 'Discord HELLO missing valid heartbeat_interval');
  }
  return { heartbeatIntervalMs: Math.round(d.heartbeat_interval) };
}

export function parseReadyEvent(d: unknown): DiscordReadyData {
  if (!isRecord(d) || !isRecord(d.user)) {
    throw new DiscordProtocolError('protocol', 'Discord READY payload missing user object');
  }
  const botUserId = typeof d.user.id === 'string' && d.user.id.trim() ? d.user.id.trim() : null;
  const username =
    typeof d.user.username === 'string' && d.user.username.trim() ? d.user.username.trim() : null;
  const sessionId =
    typeof d.session_id === 'string' && d.session_id.trim() ? d.session_id.trim() : null;
  if (!botUserId || !username || !sessionId) {
    throw new DiscordProtocolError('protocol', 'Discord READY missing required fields');
  }
  const resumeGatewayUrl =
    typeof d.resume_gateway_url === 'string' && d.resume_gateway_url.trim()
      ? d.resume_gateway_url.trim()
      : null;
  return { botUserId, username, sessionId, resumeGatewayUrl };
}

/**
 * Strip leading `<@botId>` / `<@!botId>` mention prefixes from a Discord guild message.
 */
export function stripLeadingBotMentions(content: string, botUserId: string): string {
  if (!content || !botUserId) return content.trim();
  const escaped = botUserId.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const leadingRe = new RegExp(`^(?:\\s*<@!?${escaped}>\\s*)+`);
  return content.replace(leadingRe, '').trim();
}

/**
 * Parse and filter a Discord `MESSAGE_CREATE` dispatch event.
 */
export function parseMessageCreate(
  d: unknown,
  context: { botUserId: string; chatScope: DiscordChatScope },
): MessageCreateParseResult {
  if (!isRecord(d)) return { kind: 'ignored', reason: 'invalid_payload' };
  const messageId = typeof d.id === 'string' ? d.id.trim() : '';
  const channelId = typeof d.channel_id === 'string' ? d.channel_id.trim() : '';
  const author = isRecord(d.author) ? d.author : null;
  const authorId = author && typeof author.id === 'string' ? author.id.trim() : '';

  if (
    !isValidChannelIdentifier(messageId) ||
    !isValidChannelIdentifier(channelId) ||
    !isValidChannelIdentifier(authorId)
  ) {
    return { kind: 'ignored', reason: 'invalid_payload' };
  }

  if (author?.bot === true) {
    return { kind: 'ignored', reason: 'bot_author' };
  }
  if (context.botUserId && authorId === context.botUserId) {
    return { kind: 'ignored', reason: 'self_author' };
  }
  if (typeof d.webhook_id === 'string' && d.webhook_id.trim().length > 0) {
    return { kind: 'ignored', reason: 'webhook' };
  }
  if (typeof d.type === 'number' && d.type !== 0 && d.type !== 19) {
    return { kind: 'ignored', reason: 'system_message' };
  }

  const guildId =
    typeof d.guild_id === 'string' && d.guild_id.trim().length > 0 ? d.guild_id.trim() : null;
  const rawContent = typeof d.content === 'string' ? d.content : '';
  let text = rawContent.trim();

  if (guildId !== null) {
    if (context.chatScope !== 'dm_and_mentions') {
      return { kind: 'ignored', reason: 'guild_not_enabled' };
    }
    const mentions = Array.isArray(d.mentions) ? d.mentions : [];
    const mentioned = mentions.some(
      (entry) => isRecord(entry) && typeof entry.id === 'string' && entry.id === context.botUserId,
    );
    if (!mentioned) {
      return { kind: 'ignored', reason: 'not_mentioned' };
    }
    text = stripLeadingBotMentions(rawContent, context.botUserId);
  }

  if (!text) {
    return { kind: 'ignored', reason: 'empty_content' };
  }

  return {
    kind: 'message',
    message: {
      conversationId: channelId,
      senderId: authorId,
      externalMessageId: messageId,
      text,
      replyTarget: {
        channelId,
        guildId,
        messageId,
      },
    },
  };
}

export function parseReplyTarget(raw: unknown): DiscordReplyTarget | null {
  if (!isRecord(raw)) return null;
  const channelId = typeof raw.channelId === 'string' ? raw.channelId.trim() : '';
  if (!isValidChannelIdentifier(channelId)) return null;
  const guildId =
    typeof raw.guildId === 'string' && isValidChannelIdentifier(raw.guildId.trim())
      ? raw.guildId.trim()
      : null;
  const messageId =
    typeof raw.messageId === 'string' && isValidChannelIdentifier(raw.messageId.trim())
      ? raw.messageId.trim()
      : null;
  return { channelId, guildId, messageId };
}

function isHighSurrogate(code: number): boolean {
  return code >= 0xd800 && code <= 0xdbff;
}

function isLowSurrogate(code: number): boolean {
  return code >= 0xdc00 && code <= 0xdfff;
}

function safeSurrogateBoundary(text: string, start: number, proposedEnd: number): number {
  let end = Math.min(proposedEnd, text.length);
  if (end <= start) return Math.min(text.length, start + 1);
  if (
    end < text.length &&
    end > start &&
    isHighSurrogate(text.charCodeAt(end - 1)) &&
    isLowSurrogate(text.charCodeAt(end))
  ) {
    if (end - 1 > start) {
      end -= 1;
    } else if (end + 1 <= text.length) {
      end += 1;
    }
  }
  return end;
}

/**
 * Split outbound Discord text into chunks each <= `maxChars` (default 2000) UTF-16 code units,
 * preferring paragraph, newline, and whitespace boundaries, while guaranteeing
 * that UTF-16 surrogate pairs are never split.
 */
export function splitDiscordText(
  text: string,
  maxChars: number = DISCORD_MAX_MESSAGE_LENGTH,
): string[] {
  const normalized = text.trim();
  if (!normalized) return [];
  const limit = Math.max(2, Math.floor(maxChars));
  if (normalized.length <= limit) return [normalized];

  const chunks: string[] = [];
  let cursor = 0;

  while (cursor < normalized.length) {
    while (
      cursor < normalized.length &&
      (normalized[cursor] === ' ' ||
        normalized[cursor] === '\t' ||
        normalized[cursor] === '\n' ||
        normalized[cursor] === '\r')
    ) {
      cursor += 1;
    }
    if (cursor >= normalized.length) break;

    if (normalized.length - cursor <= limit) {
      const tail = normalized.slice(cursor).trimEnd();
      if (tail) chunks.push(tail);
      break;
    }

    const hardEnd = safeSurrogateBoundary(normalized, cursor, cursor + limit);
    const minBreak = cursor + Math.floor(limit / 2);

    let cut = -1;
    const paraIdx = normalized.lastIndexOf('\n\n', hardEnd - 2);
    if (paraIdx >= minBreak) {
      cut = paraIdx;
    }
    if (cut === -1) {
      const lineIdx = normalized.lastIndexOf('\n', hardEnd - 1);
      if (lineIdx >= minBreak) {
        cut = lineIdx;
      }
    }
    if (cut === -1) {
      for (let i = hardEnd - 1; i >= minBreak; i -= 1) {
        const ch = normalized[i]!;
        if (ch === ' ' || ch === '\t') {
          cut = i;
          break;
        }
      }
    }
    const splitAt = cut > cursor ? cut : hardEnd;
    const piece = normalized.slice(cursor, splitAt).trimEnd();
    if (piece) {
      chunks.push(piece);
    }
    cursor = splitAt;
  }

  return chunks;
}

export function buildPairingGuideMessage(senderId: string): string {
  return (
    `This Discord sender (${senderId}) is pending approval in Maka. ` +
    'Open Maka Settings -> Channels -> Discord and approve this sender to start chatting.'
  );
}
