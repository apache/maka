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

import { DINGTALK_DEFAULT_API_BASE_URL, type DingTalkChatScope } from './contract.js';

export const DINGTALK_BOT_CALLBACK_TOPIC = '/v1.0/im/bot/messages/get' as const;
export const DINGTALK_STREAM_UA = 'maka-channel-dingtalk/1.0' as const;
export const DINGTALK_DEFAULT_LOCAL_IP = '127.0.0.1' as const;

export const DEFAULT_MAX_OUTBOUND_CODE_POINTS = 4_000;
export const MAX_INBOUND_UTF8_BYTES = 64 * 1024;
export const MAX_DIAGNOSTIC_UTF8_BYTES = 512;
export const DEFAULT_TOKEN_REFRESH_MARGIN_MS = 300_000;
export const DEFAULT_PING_WATCHDOG_MS = 90_000;
export const SESSION_WEBHOOK_EXPIRY_MARGIN_MS = 5_000;
export const MAX_SEEN_MESSAGE_IDS = 1024;
export const MIN_RETRY_AFTER_MS = 250;
export const MAX_RETRY_AFTER_MS = 60_000;
export const DEFAULT_RATE_LIMIT_DELAY_MS = 2_000;
export const PAIRING_GUIDANCE_TEXT =
  'Your account is not paired with Maka yet. Please approve this sender in Maka Settings → Channels → DingTalk, then send your message again.';

const TOKEN_INVALID_CODES = new Set([
  'InvalidAuthentication',
  'invalidAccessToken',
  'invalid_token',
  '40014',
  '42001',
]);

const FATAL_AUTH_CODES = new Set([
  'InvalidClientIdOrSecret',
  'InvalidAppKey',
  'InvalidAppSecret',
  'AuthFailed',
  'Forbidden.AccessDenied',
  'invalidParameter.appKey.notFound',
  'invalidParameter.appKey.invalid',
  'invalidParameter.appSecret.invalid',
  'invalidParameter.clientId.invalid',
  'invalidParameter.clientSecret.invalid',
  '40001',
  '40089',
  '43004',
]);

const RATE_LIMIT_CODES = new Set(['Throttling', 'TooManyRequests', '88', '90018']);

const RETRYABLE_API_CODES = new Set(['ServiceUnavailable', 'InternalError']);

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder('utf-8', { fatal: false });
const isRecord = (v: unknown): v is Record<string, unknown> =>
  v !== null && typeof v === 'object' && !Array.isArray(v);

export interface HttpFetchRequest {
  url: string;
  method?: string;
  headers?: Record<string, string>;
  body?: string | null;
  timeoutMs?: number;
}

export interface HttpFetchResponse {
  status: number;
  ok: boolean;
  headers: Record<string, string>;
  body: string;
}

export interface HttpClient {
  fetch(request: HttpFetchRequest): Promise<HttpFetchResponse>;
}

export interface UrlValidationOptions {
  allowLoopbackHttp?: boolean;
}

export type DingTalkProtocolErrorKind =
  | 'invalid_config'
  | 'http_error'
  | 'auth_error'
  | 'token_expired'
  | 'rate_limited'
  | 'api_error'
  | 'protocol';

export class DingTalkProtocolError extends Error {
  readonly kind: DingTalkProtocolErrorKind;
  readonly code?: string;
  readonly status?: number;
  readonly retryable: boolean;
  readonly retryAfterMs?: number;

  constructor(
    kind: DingTalkProtocolErrorKind,
    message: string,
    options?: { code?: string; status?: number; retryable?: boolean; retryAfterMs?: number },
  ) {
    super(message);
    this.name = 'DingTalkProtocolError';
    this.kind = kind;
    this.code = options?.code;
    this.status = options?.status;
    this.retryable = options?.retryable ?? false;
    this.retryAfterMs = options?.retryAfterMs;
  }
}

export interface DingTalkConfigFields {
  label: string;
  clientId: string;
  apiBaseUrl: string;
  chatScope: DingTalkChatScope;
}

export interface ParsedDingTalkAccountConfig {
  label?: string;
  clientId: string;
  apiBaseUrl: string;
  customApiBaseUrl?: string;
  chatScope: DingTalkChatScope;
}

export interface DingTalkStreamEndpoint {
  endpoint: string;
  ticket: string;
  wsUrl: string;
}

export interface DingTalkStreamFrameHeaders {
  appId?: string;
  connectionId?: string;
  contentType?: string;
  messageId: string;
  time?: string;
  topic?: string;
}

export interface DingTalkStreamFrame {
  specVersion?: string;
  type: string;
  headers: DingTalkStreamFrameHeaders;
  data?: string;
}

export interface DingTalkStreamAckFrame {
  code: number;
  headers: {
    contentType: 'application/json';
    messageId: string;
  };
  message: string;
  data: string;
}

export interface DingTalkReplyTarget {
  conversationId: string;
  chatType: 'p2p' | 'group';
  senderId: string;
  senderStaffId?: string;
  senderNick?: string;
  robotCode?: string;
  sessionWebhook?: string;
  sessionWebhookExpiredTime?: number;
}

export interface ParsedDingTalkInboundMessage {
  msgId: string;
  conversationId: string;
  chatType: 'p2p' | 'group';
  senderId: string;
  senderStaffId?: string;
  senderNick?: string;
  text: string;
  replyTarget: DingTalkReplyTarget;
}

const stripHost = (h: string): string => {
  const s = h.toLowerCase();
  return (s.startsWith('[') && s.endsWith(']') ? s.slice(1, -1) : s).replace(/\.+$/, '');
};

const isLoopbackHost = (host: string): boolean => {
  const h = stripHost(host);
  return h === 'localhost' || h.endsWith('.localhost') || h === '127.0.0.1' || h === '::1';
};

function isBlockedIpv4(ip: string): boolean {
  const parts = ip.split('.');
  if (parts.length !== 4 || parts.some((p) => !/^\d{1,3}$/.test(p))) return false;
  const nums = parts.map((p) => Number.parseInt(p, 10));
  if (nums.some((n) => n < 0 || n > 255)) return true;
  const [a, b] = nums as [number, number, number, number];
  return (
    a === 0 ||
    a === 10 ||
    a === 127 ||
    (a === 100 && b >= 64 && b <= 127) ||
    (a === 169 && b === 254) ||
    (a === 172 && b >= 16 && b <= 31) ||
    (a === 192 && b === 168) ||
    a >= 224
  );
}

function isOfficialDingTalkHost(host: string): boolean {
  const h = stripHost(host);
  if (!h || h.startsWith('.') || h.includes('..')) return false;
  return h.endsWith('.dingtalk.com') && h.length > '.dingtalk.com'.length;
}

function isBlockedIpv6(host: string): boolean {
  const h = stripHost(host);
  if (!h.includes(':')) return false;
  if (h === '::' || h === '::1') return true;
  // WHATWG URL canonicalizes IPv4-compatible ([::127.0.0.1] -> ::7f00:1) and NAT64 ([64:ff9b::127.0.0.1]).
  if (/^::(?:\d+\.\d+\.\d+\.\d+|[0-9a-f]{1,4}:[0-9a-f]{1,4})$/.test(h)) return true;
  if (/^64:ff9b(?::1)?:/.test(h)) return true;
  if (/^100::/.test(h)) return true;
  if (h.startsWith('::ffff:')) {
    const mapped = h.slice('::ffff:'.length);
    if (mapped.includes('.')) return isBlockedIpv4(mapped);
    const hexParts = mapped.split(':');
    if (hexParts.length === 2 && hexParts.every((p) => /^[0-9a-f]{1,4}$/.test(p))) {
      const hi = Number.parseInt(hexParts[0]!, 16);
      const lo = Number.parseInt(hexParts[1]!, 16);
      return isBlockedIpv4(`${(hi >> 8) & 255}.${hi & 255}.${(lo >> 8) & 255}.${lo & 255}`);
    }
    return true;
  }
  const first = h.split(':')[0] ?? '';
  if (/^f[cd][0-9a-f]{2}$/.test(first)) return true;
  if (/^fe[89ab][0-9a-f]$/.test(first)) return true;
  if (/^ff[0-9a-f]{2}$/.test(first)) return true;
  return false;
}

function assertSafeHost(host: string, allowLoopback: boolean, label: string): void {
  const normalized = stripHost(host);
  if (!normalized || normalized.startsWith('.') || normalized.includes('..')) {
    throw new DingTalkProtocolError('invalid_config', `${label} must include a valid hostname`);
  }
  if (allowLoopback && isLoopbackHost(normalized)) return;
  if (
    isLoopbackHost(normalized) ||
    isBlockedIpv4(normalized) ||
    isBlockedIpv6(normalized) ||
    normalized.includes(':')
  ) {
    throw new DingTalkProtocolError(
      'invalid_config',
      `${label} cannot target private, link-local, loopback, or bare IPv6 addresses`,
    );
  }
}

export function normalizeApiBaseUrl(raw?: string | null, options?: UrlValidationOptions): string {
  const trimmed = typeof raw === 'string' ? raw.trim() : '';
  if (!trimmed) return DINGTALK_DEFAULT_API_BASE_URL;

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    throw new DingTalkProtocolError('invalid_config', 'API base URL is not a valid URL');
  }
  if (parsed.username || parsed.password) {
    throw new DingTalkProtocolError('invalid_config', 'API base URL cannot contain credentials');
  }
  if (parsed.search || parsed.hash) {
    throw new DingTalkProtocolError(
      'invalid_config',
      'API base URL cannot include query parameters or fragments',
    );
  }

  const allowLoopback = options?.allowLoopbackHttp === true;
  if (parsed.protocol === 'http:') {
    if (!allowLoopback || !isLoopbackHost(parsed.hostname)) {
      throw new DingTalkProtocolError('invalid_config', 'API base URL must use https://');
    }
  } else if (parsed.protocol !== 'https:') {
    throw new DingTalkProtocolError('invalid_config', 'API base URL must use https://');
  }

  assertSafeHost(parsed.hostname, allowLoopback, 'API base URL');
  const cleanPath = parsed.pathname.replace(/\/+$/, '');
  return `${parsed.origin}${cleanPath}`;
}

export function buildStreamWsUrl(
  endpoint: string,
  ticket: string,
  apiBaseUrl: string = DINGTALK_DEFAULT_API_BASE_URL,
  options?: UrlValidationOptions,
): string {
  const cleanEndpoint = endpoint.trim();
  const cleanTicket = ticket.trim();
  if (!cleanEndpoint || !cleanTicket) {
    throw new DingTalkProtocolError('protocol', 'Stream endpoint and ticket are required');
  }

  let parsed: URL;
  let baseParsed: URL;
  try {
    parsed = new URL(cleanEndpoint);
    baseParsed = new URL(apiBaseUrl);
  } catch {
    throw new DingTalkProtocolError('protocol', 'Stream endpoint is not a valid WebSocket URL');
  }
  if (parsed.username || parsed.password || parsed.hash) {
    throw new DingTalkProtocolError(
      'protocol',
      'Stream endpoint cannot contain credentials or fragments',
    );
  }
  const allowLoopback = options?.allowLoopbackHttp === true;
  const wsHost = stripHost(parsed.hostname);
  const baseHost = stripHost(baseParsed.hostname);

  if (parsed.protocol === 'ws:') {
    if (!allowLoopback || !isLoopbackHost(wsHost)) {
      throw new DingTalkProtocolError('protocol', 'Stream endpoint must use wss://');
    }
  } else if (parsed.protocol !== 'wss:') {
    throw new DingTalkProtocolError('protocol', 'Stream endpoint must use wss://');
  }

  assertSafeHost(wsHost, allowLoopback, 'Stream endpoint');

  // Bind returned Stream endpoint to official DingTalk host (default 443) or configured proxy host.
  const isOfficialStreamTarget =
    parsed.protocol === 'wss:' && parsed.port === '' && isOfficialDingTalkHost(wsHost);
  if (isOfficialDingTalkHost(baseHost)) {
    if (!isOfficialStreamTarget) {
      throw new DingTalkProtocolError(
        'protocol',
        'Stream endpoint must target an official DingTalk wss:// host on default port',
      );
    }
  } else if (wsHost !== baseHost && !isOfficialStreamTarget) {
    throw new DingTalkProtocolError(
      'protocol',
      'Stream endpoint host does not match configured API base URL or official DingTalk domain',
    );
  }

  parsed.searchParams.set('ticket', cleanTicket);
  return parsed.toString();
}

export function isTrustedSessionWebhookUrl(
  webhookUrl: string,
  apiBaseUrl: string,
  options?: UrlValidationOptions,
): boolean {
  const trimmed = webhookUrl.trim();
  if (!trimmed) return false;

  let parsed: URL;
  let baseParsed: URL;
  try {
    parsed = new URL(trimmed);
    baseParsed = new URL(apiBaseUrl);
  } catch {
    return false;
  }
  if (parsed.username || parsed.password || parsed.hash) return false;

  const allowLoopback = options?.allowLoopbackHttp === true;
  const host = stripHost(parsed.hostname);
  if (!host) return false;

  if (parsed.protocol === 'http:') {
    if (!allowLoopback || !isLoopbackHost(host)) return false;
  } else if (parsed.protocol !== 'https:') {
    return false;
  }

  try {
    assertSafeHost(host, allowLoopback, 'sessionWebhook');
  } catch {
    return false;
  }

  if (parsed.origin === baseParsed.origin) return true;
  if (parsed.protocol === 'https:' && parsed.port === '' && isOfficialDingTalkHost(host)) {
    return true;
  }
  return false;
}

export function truncateUtf8Safe(input: string, maxBytes: number): string {
  if (maxBytes <= 0 || !input) return '';
  if (textEncoder.encode(input).byteLength <= maxBytes) return input;
  let total = 0;
  let out = '';
  for (const ch of input) {
    const len = textEncoder.encode(ch).byteLength;
    if (total + len > maxBytes) break;
    out += ch;
    total += len;
  }
  return out;
}

export function redactDiagnostic(message: string, secrets: readonly string[] = []): string {
  let out = message;
  for (const s of secrets) {
    if (s && s.length >= 4) out = out.split(s).join('[REDACTED]');
  }
  out = out
    .replace(/([?&](?:ticket|access_token|session)=)[^&#\s]+/gi, '$1[REDACTED]')
    .replace(
      /("(?:clientSecret|appSecret|accessToken|ticket)"\s*:\s*")[^"]+(")/gi,
      '$1[REDACTED]$2',
    );
  return truncateUtf8Safe(out.replace(/[\r\n]+/g, ' ').trim(), MAX_DIAGNOSTIC_UTF8_BYTES);
}

export function serializeDingTalkCredential(clientSecret: string): string {
  return JSON.stringify({ clientSecret: clientSecret.trim() });
}

export function parseDingTalkCredential(raw: string | null | undefined): string | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (trimmed.startsWith('{')) {
    try {
      const parsed: unknown = JSON.parse(trimmed);
      if (
        isRecord(parsed) &&
        typeof parsed.clientSecret === 'string' &&
        parsed.clientSecret.trim()
      ) {
        return parsed.clientSecret.trim();
      }
      return null;
    } catch {
      return null;
    }
  }
  return trimmed;
}

export function readDingTalkConfigFields(raw: unknown): DingTalkConfigFields {
  if (!isRecord(raw)) {
    return {
      label: '',
      clientId: '',
      apiBaseUrl: '',
      chatScope: 'p2p_and_group_mentions',
    };
  }
  const label = typeof raw.label === 'string' ? raw.label.trim() : '';
  const clientId = typeof raw.clientId === 'string' ? raw.clientId.trim() : '';
  const apiBaseUrl = typeof raw.apiBaseUrl === 'string' ? raw.apiBaseUrl.trim() : '';
  const chatScope: DingTalkChatScope = raw.chatScope === 'p2p' ? 'p2p' : 'p2p_and_group_mentions';
  return { label, clientId, apiBaseUrl, chatScope };
}

export function parseDingTalkAccountConfig(
  raw: unknown,
  options?: UrlValidationOptions,
): ParsedDingTalkAccountConfig {
  const fields = readDingTalkConfigFields(raw);
  if (!fields.clientId) {
    throw new DingTalkProtocolError('invalid_config', 'DingTalk Client ID (AppKey) is required');
  }
  const apiBaseUrl = normalizeApiBaseUrl(fields.apiBaseUrl, options);
  return {
    ...(fields.label ? { label: fields.label } : {}),
    clientId: fields.clientId,
    apiBaseUrl,
    ...(fields.apiBaseUrl ? { customApiBaseUrl: apiBaseUrl } : {}),
    chatScope: fields.chatScope,
  };
}

export function parseRetryAfterMs(
  headers: Readonly<Record<string, string>>,
  now: number = Date.now(),
): number | undefined {
  let raw: string | undefined;
  for (const [k, v] of Object.entries(headers)) {
    if (k.toLowerCase() === 'retry-after') {
      raw = v.trim();
      break;
    }
  }
  if (!raw) return undefined;
  if (/^\d+(?:\.\d+)?$/.test(raw)) {
    const ms = Math.round(Number.parseFloat(raw) * 1_000);
    return Math.min(MAX_RETRY_AFTER_MS, Math.max(MIN_RETRY_AFTER_MS, ms));
  }
  const ts = Date.parse(raw);
  if (Number.isFinite(ts)) {
    const delta = ts - now;
    return Math.min(MAX_RETRY_AFTER_MS, Math.max(MIN_RETRY_AFTER_MS, delta));
  }
  return undefined;
}

function parseJsonBody(body: string): Record<string, unknown> | null {
  if (!body.trim()) return null;
  try {
    const parsed: unknown = JSON.parse(body);
    return isRecord(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

function hasApiErrorBody(parsed: Record<string, unknown> | null): boolean {
  if (!parsed) return false;
  if (typeof parsed.code === 'string') {
    const trimmed = parsed.code.trim();
    if (trimmed !== '' && trimmed !== '0') return true;
  }
  if (typeof parsed.code === 'number' && Number.isFinite(parsed.code) && parsed.code !== 0) {
    return true;
  }
  if (
    typeof parsed.errcode === 'number' &&
    Number.isFinite(parsed.errcode) &&
    parsed.errcode !== 0
  ) {
    return true;
  }
  return false;
}

function extractApiError(
  parsed: Record<string, unknown> | null,
  status: number,
): { code?: string; message: string } {
  const strCode = typeof parsed?.code === 'string' ? parsed.code.trim() : '';
  const rawCode =
    strCode !== '' && strCode !== '0'
      ? strCode
      : typeof parsed?.code === 'number' && Number.isFinite(parsed.code) && parsed.code !== 0
        ? String(parsed.code)
        : typeof parsed?.errcode === 'number' &&
            Number.isFinite(parsed.errcode) &&
            parsed.errcode !== 0
          ? String(parsed.errcode)
          : undefined;
  const rawMessage =
    typeof parsed?.message === 'string' && parsed.message.trim()
      ? parsed.message.trim()
      : typeof parsed?.errmsg === 'string' && parsed.errmsg.trim()
        ? parsed.errmsg.trim()
        : `HTTP ${status}`;
  return { code: rawCode, message: rawMessage };
}

function isFatalAuthCode(code?: string, message?: string): boolean {
  if (code && FATAL_AUTH_CODES.has(code)) return true;
  if (
    code &&
    /invalid.*(?:appkey|appsecret|clientid|clientsecret)|forbidden|unauthorized/i.test(code)
  ) {
    return true;
  }
  if (
    message &&
    /invalid\s+(?:appkey|appsecret|clientid|clientsecret|client_id|client_secret)|illegal\s+client/i.test(
      message,
    )
  ) {
    return true;
  }
  return false;
}

function classifyHttpError(
  res: HttpFetchResponse,
  context: 'credential' | 'token_api',
  now: number,
): DingTalkProtocolError {
  const parsed = parseJsonBody(res.body);
  const { code, message } = extractApiError(parsed, res.status);
  if (res.status === 429 || (code && RATE_LIMIT_CODES.has(code))) {
    const retryAfterMs = parseRetryAfterMs(res.headers, now) ?? DEFAULT_RATE_LIMIT_DELAY_MS;
    return new DingTalkProtocolError('rate_limited', `DingTalk rate limited: ${message}`, {
      code,
      status: res.status,
      retryable: true,
      retryAfterMs,
    });
  }
  if (context === 'token_api' && (res.status === 401 || (code && TOKEN_INVALID_CODES.has(code)))) {
    return new DingTalkProtocolError('token_expired', `DingTalk access token expired: ${message}`, {
      code,
      status: res.status,
      retryable: true,
    });
  }
  if (
    context === 'credential' &&
    (res.status === 401 || res.status === 403 || isFatalAuthCode(code, message))
  ) {
    return new DingTalkProtocolError('auth_error', `DingTalk authentication failed: ${message}`, {
      code,
      status: res.status,
      retryable: false,
    });
  }
  if (res.status >= 500 || res.status === 408 || (code && RETRYABLE_API_CODES.has(code))) {
    return new DingTalkProtocolError('http_error', `DingTalk temporary error: ${message}`, {
      code,
      status: res.status,
      retryable: true,
    });
  }
  if (res.status === 403) {
    return new DingTalkProtocolError('auth_error', `DingTalk permission denied: ${message}`, {
      code,
      status: res.status,
      retryable: false,
    });
  }
  return new DingTalkProtocolError('api_error', `DingTalk API error: ${message}`, {
    code,
    status: res.status,
    retryable: false,
  });
}

export class AccessTokenManager {
  private readonly http: HttpClient;
  private readonly apiBaseUrl: string;
  private readonly clientId: string;
  private readonly clientSecret: string;
  private readonly now: () => number;
  private readonly refreshMarginMs: number;
  private readonly timeoutMs?: number;

  private cachedToken: string | null = null;
  private expiresAt = 0;
  private inFlight: Promise<string> | null = null;

  constructor(
    http: HttpClient,
    apiBaseUrl: string,
    clientId: string,
    clientSecret: string,
    options?: { now?: () => number; refreshMarginMs?: number; timeoutMs?: number },
  ) {
    this.http = http;
    this.apiBaseUrl = apiBaseUrl;
    this.clientId = clientId;
    this.clientSecret = clientSecret;
    this.now = options?.now ?? (() => Date.now());
    this.refreshMarginMs = options?.refreshMarginMs ?? DEFAULT_TOKEN_REFRESH_MARGIN_MS;
    this.timeoutMs = options?.timeoutMs;
  }

  invalidate(): void {
    this.cachedToken = null;
    this.expiresAt = 0;
  }

  async getToken(forceRefresh = false): Promise<string> {
    if (!forceRefresh && this.cachedToken && this.now() < this.expiresAt - this.refreshMarginMs) {
      return this.cachedToken;
    }
    if (this.inFlight) return await this.inFlight;
    const promise = this.fetchFreshToken();
    this.inFlight = promise;
    try {
      return await promise;
    } finally {
      if (this.inFlight === promise) this.inFlight = null;
    }
  }

  private async fetchFreshToken(): Promise<string> {
    let res: HttpFetchResponse;
    try {
      res = await this.http.fetch({
        url: `${this.apiBaseUrl}/v1.0/oauth2/accessToken`,
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          Accept: 'application/json',
        },
        body: JSON.stringify({
          appKey: this.clientId,
          appSecret: this.clientSecret,
        }),
        timeoutMs: this.timeoutMs,
      });
    } catch (error) {
      throw new DingTalkProtocolError(
        'http_error',
        `DingTalk OAuth request failed: ${error instanceof Error ? error.message : String(error)}`,
        { retryable: true },
      );
    }

    if (!res.ok) {
      throw classifyHttpError(res, 'credential', this.now());
    }

    const parsed = parseJsonBody(res.body);
    if (!parsed) {
      throw new DingTalkProtocolError('protocol', 'DingTalk OAuth response was not valid JSON', {
        retryable: true,
      });
    }
    if (hasApiErrorBody(parsed)) {
      throw classifyHttpError({ ...res, status: 400, ok: false }, 'credential', this.now());
    }

    const token = typeof parsed.accessToken === 'string' ? parsed.accessToken.trim() : '';
    const expireInRaw =
      typeof parsed.expireIn === 'number' && Number.isFinite(parsed.expireIn)
        ? parsed.expireIn
        : 7_200;
    if (!token) {
      throw new DingTalkProtocolError('protocol', 'DingTalk OAuth response missing accessToken', {
        retryable: false,
      });
    }
    this.cachedToken = token;
    this.expiresAt = this.now() + Math.max(60, expireInRaw) * 1_000;
    return token;
  }
}

export async function openStreamConnection(
  http: HttpClient,
  apiBaseUrl: string,
  clientId: string,
  clientSecret: string,
  options?: UrlValidationOptions & { timeoutMs?: number; now?: () => number },
): Promise<DingTalkStreamEndpoint> {
  let res: HttpFetchResponse;
  try {
    res = await http.fetch({
      url: `${apiBaseUrl}/v1.0/gateway/connections/open`,
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        Accept: 'application/json',
      },
      body: JSON.stringify({
        clientId,
        clientSecret,
        subscriptions: [{ type: 'CALLBACK', topic: DINGTALK_BOT_CALLBACK_TOPIC }],
        ua: DINGTALK_STREAM_UA,
        localIp: DINGTALK_DEFAULT_LOCAL_IP,
      }),
      timeoutMs: options?.timeoutMs,
    });
  } catch (error) {
    throw new DingTalkProtocolError(
      'http_error',
      `DingTalk stream registration failed: ${error instanceof Error ? error.message : String(error)}`,
      { retryable: true },
    );
  }

  const now = options?.now ? options.now() : Date.now();
  if (!res.ok) {
    throw classifyHttpError(res, 'credential', now);
  }

  const parsed = parseJsonBody(res.body);
  if (!parsed) {
    throw new DingTalkProtocolError(
      'protocol',
      'DingTalk stream registration returned invalid JSON',
      { retryable: true },
    );
  }
  if (hasApiErrorBody(parsed)) {
    throw classifyHttpError({ ...res, status: 400, ok: false }, 'credential', now);
  }

  const endpoint = typeof parsed.endpoint === 'string' ? parsed.endpoint.trim() : '';
  const ticket = typeof parsed.ticket === 'string' ? parsed.ticket.trim() : '';
  if (!endpoint || !ticket) {
    throw new DingTalkProtocolError(
      'protocol',
      'DingTalk stream registration missing endpoint or ticket',
      { retryable: true },
    );
  }
  const wsUrl = buildStreamWsUrl(endpoint, ticket, apiBaseUrl, options);
  return { endpoint, ticket, wsUrl };
}

export function parseStreamFrame(rawText: string): DingTalkStreamFrame | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(rawText);
  } catch {
    return null;
  }
  if (!isRecord(parsed)) return null;
  const type = typeof parsed.type === 'string' ? parsed.type.trim() : '';
  const headers = isRecord(parsed.headers) ? parsed.headers : null;
  const messageId = typeof headers?.messageId === 'string' ? headers.messageId.trim() : '';
  if (!type || !headers || !messageId) return null;

  return {
    ...(typeof parsed.specVersion === 'string' ? { specVersion: parsed.specVersion } : {}),
    type,
    headers: {
      ...(typeof headers.appId === 'string' ? { appId: headers.appId } : {}),
      ...(typeof headers.connectionId === 'string' ? { connectionId: headers.connectionId } : {}),
      ...(typeof headers.contentType === 'string' ? { contentType: headers.contentType } : {}),
      messageId,
      ...(typeof headers.time === 'string' ? { time: headers.time } : {}),
      ...(typeof headers.topic === 'string' ? { topic: headers.topic.trim() } : {}),
    },
    ...(typeof parsed.data === 'string' ? { data: parsed.data } : {}),
  };
}

export function buildPingAckFrame(frame: DingTalkStreamFrame): DingTalkStreamAckFrame {
  return {
    code: 200,
    headers: {
      contentType: 'application/json',
      messageId: frame.headers.messageId,
    },
    message: 'OK',
    data: frame.data ?? '{}',
  };
}

export function buildCallbackAckFrame(messageId: string, data = '{}'): DingTalkStreamAckFrame {
  return {
    code: 200,
    headers: {
      contentType: 'application/json',
      messageId,
    },
    message: 'OK',
    data,
  };
}

export function stripGroupBotMention(text: string): string {
  // DingTalk strips the @Bot mention server-side leaving leading spaces/U+2005; preserve user @mentions.
  return text.replace(/^[\s\u00a0\u2005]+|[\s\u00a0\u2005]+$/g, '');
}

function extractCallbackText(payload: Record<string, unknown>, chatType: 'p2p' | 'group'): string {
  const msgtype = typeof payload.msgtype === 'string' ? payload.msgtype.trim() : '';
  let raw = '';
  if (!msgtype || msgtype === 'text') {
    const textObj = isRecord(payload.text) ? payload.text : null;
    if (typeof textObj?.content === 'string') {
      raw = textObj.content;
    }
  } else if (msgtype === 'richText') {
    const content = isRecord(payload.content) ? payload.content : null;
    const segments = Array.isArray(content?.richText) ? content.richText : [];
    const parts: string[] = [];
    for (const seg of segments) {
      if (isRecord(seg) && typeof seg.text === 'string') parts.push(seg.text);
    }
    raw = parts.join('');
  }
  if (!raw) return '';
  return chatType === 'group' ? stripGroupBotMention(raw) : raw.trim();
}

export function parseDingTalkBotMessage(
  dataJson: string | undefined,
  chatScope: DingTalkChatScope,
): ParsedDingTalkInboundMessage | null {
  if (!dataJson) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(dataJson);
  } catch {
    return null;
  }
  if (!isRecord(parsed)) return null;

  const msgId = typeof parsed.msgId === 'string' ? parsed.msgId.trim() : '';
  const conversationId =
    typeof parsed.conversationId === 'string' ? parsed.conversationId.trim() : '';
  const convType =
    typeof parsed.conversationType === 'string'
      ? parsed.conversationType.trim()
      : typeof parsed.conversationType === 'number'
        ? String(parsed.conversationType)
        : '';
  const chatType: 'p2p' | 'group' | null =
    convType === '1' ? 'p2p' : convType === '2' ? 'group' : null;
  if (!msgId || !conversationId || !chatType) return null;

  if (chatType === 'group' && chatScope !== 'p2p_and_group_mentions') {
    return null;
  }
  if (chatType === 'group' && parsed.isInAtList === false) {
    return null;
  }

  const senderStaffId =
    typeof parsed.senderStaffId === 'string' && parsed.senderStaffId.trim()
      ? parsed.senderStaffId.trim()
      : undefined;
  const rawSenderId =
    typeof parsed.senderId === 'string' && parsed.senderId.trim()
      ? parsed.senderId.trim()
      : undefined;
  const senderId = senderStaffId ?? rawSenderId;
  if (!senderId) return null;

  const text = extractCallbackText(parsed, chatType);
  if (!text) return null;

  const senderNick =
    typeof parsed.senderNick === 'string' && parsed.senderNick.trim()
      ? parsed.senderNick.trim()
      : undefined;
  const robotCode =
    typeof parsed.robotCode === 'string' && parsed.robotCode.trim()
      ? parsed.robotCode.trim()
      : undefined;
  const sessionWebhook =
    typeof parsed.sessionWebhook === 'string' && parsed.sessionWebhook.trim()
      ? parsed.sessionWebhook.trim()
      : undefined;
  let sessionWebhookExpiredTime: number | undefined;
  if (
    typeof parsed.sessionWebhookExpiredTime === 'number' &&
    Number.isFinite(parsed.sessionWebhookExpiredTime) &&
    parsed.sessionWebhookExpiredTime > 0
  ) {
    sessionWebhookExpiredTime =
      parsed.sessionWebhookExpiredTime < 1_000_000_000_000
        ? Math.round(parsed.sessionWebhookExpiredTime * 1_000)
        : Math.round(parsed.sessionWebhookExpiredTime);
  }

  const replyTarget: DingTalkReplyTarget = {
    conversationId,
    chatType,
    senderId,
    ...(senderStaffId ? { senderStaffId } : {}),
    ...(senderNick ? { senderNick } : {}),
    ...(robotCode ? { robotCode } : {}),
    ...(sessionWebhook ? { sessionWebhook } : {}),
    ...(sessionWebhookExpiredTime !== undefined ? { sessionWebhookExpiredTime } : {}),
  };

  return {
    msgId,
    conversationId,
    chatType,
    senderId,
    ...(senderStaffId ? { senderStaffId } : {}),
    ...(senderNick ? { senderNick } : {}),
    text,
    replyTarget,
  };
}

export function parseReplyTarget(raw: unknown): DingTalkReplyTarget | null {
  if (!isRecord(raw)) return null;
  const conversationId = typeof raw.conversationId === 'string' ? raw.conversationId.trim() : '';
  const chatType: 'p2p' | 'group' | null =
    raw.chatType === 'p2p' ? 'p2p' : raw.chatType === 'group' ? 'group' : null;
  const senderStaffId =
    typeof raw.senderStaffId === 'string' && raw.senderStaffId.trim()
      ? raw.senderStaffId.trim()
      : undefined;
  const senderId =
    (typeof raw.senderId === 'string' && raw.senderId.trim() ? raw.senderId.trim() : undefined) ??
    senderStaffId;
  if (!conversationId || !chatType || !senderId) return null;

  const senderNick =
    typeof raw.senderNick === 'string' && raw.senderNick.trim() ? raw.senderNick.trim() : undefined;
  const robotCode =
    typeof raw.robotCode === 'string' && raw.robotCode.trim() ? raw.robotCode.trim() : undefined;
  const sessionWebhook =
    typeof raw.sessionWebhook === 'string' && raw.sessionWebhook.trim()
      ? raw.sessionWebhook.trim()
      : undefined;
  const sessionWebhookExpiredTime =
    typeof raw.sessionWebhookExpiredTime === 'number' &&
    Number.isFinite(raw.sessionWebhookExpiredTime) &&
    raw.sessionWebhookExpiredTime > 0
      ? Math.round(raw.sessionWebhookExpiredTime)
      : undefined;

  return {
    conversationId,
    chatType,
    senderId,
    ...(senderStaffId ? { senderStaffId } : {}),
    ...(senderNick ? { senderNick } : {}),
    ...(robotCode ? { robotCode } : {}),
    ...(sessionWebhook ? { sessionWebhook } : {}),
    ...(sessionWebhookExpiredTime !== undefined ? { sessionWebhookExpiredTime } : {}),
  };
}

export function splitOutboundText(
  text: string,
  maxCodePoints = DEFAULT_MAX_OUTBOUND_CODE_POINTS,
): string[] {
  const limit = Math.max(64, maxCodePoints);
  const normalized = text.replace(/\r\n/g, '\n').trim();
  if (!normalized) return [];

  const cps = Array.from(normalized);
  if (cps.length <= limit) return [normalized];

  const out: string[] = [];
  let start = 0;
  while (start < cps.length) {
    if (cps.length - start <= limit) {
      const tail = cps.slice(start).join('').trim();
      if (tail) out.push(tail);
      break;
    }
    const end = start + limit;
    let split = end;
    const minBreak = start + Math.floor(limit * 0.5);

    for (let i = end; i > minBreak; i -= 1) {
      if (cps[i - 1] === '\n' && cps[i - 2] === '\n') {
        split = i;
        break;
      }
    }
    if (split === end) {
      for (let i = end; i > minBreak; i -= 1) {
        if (cps[i - 1] === '\n') {
          split = i;
          break;
        }
      }
    }
    if (split === end) {
      for (let i = end; i > minBreak; i -= 1) {
        if (/\s/.test(cps[i - 1]!)) {
          split = i;
          break;
        }
      }
    }

    const chunk = cps.slice(start, split).join('').trim();
    if (chunk) out.push(chunk);
    start = split;
    while (start < cps.length && /\s/.test(cps[start]!)) start += 1;
  }
  return out;
}

export type DeliveryTransport = 'webhook' | 'openapi';

export async function sendDingTalkTextChunk(
  http: HttpClient,
  apiBaseUrl: string,
  clientId: string,
  tokenManager: AccessTokenManager,
  replyTarget: DingTalkReplyTarget,
  content: string,
  options?: UrlValidationOptions & {
    preferOpenApi?: boolean;
    timeoutMs?: number;
    now?: () => number;
  },
): Promise<DeliveryTransport> {
  const getNow = () => (options?.now ? options.now() : Date.now());
  const canTryWebhook =
    !options?.preferOpenApi &&
    Boolean(replyTarget.sessionWebhook) &&
    isTrustedSessionWebhookUrl(replyTarget.sessionWebhook!, apiBaseUrl, options) &&
    (replyTarget.sessionWebhookExpiredTime === undefined ||
      getNow() < replyTarget.sessionWebhookExpiredTime - SESSION_WEBHOOK_EXPIRY_MARGIN_MS);

  if (canTryWebhook) {
    let res: HttpFetchResponse;
    try {
      res = await http.fetch({
        url: replyTarget.sessionWebhook!,
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          Accept: 'application/json',
        },
        body: JSON.stringify({
          msgtype: 'text',
          text: { content },
        }),
        timeoutMs: options?.timeoutMs,
      });
    } catch (error) {
      throw new DingTalkProtocolError(
        'http_error',
        `DingTalk sessionWebhook request failed: ${error instanceof Error ? error.message : String(error)}`,
        { retryable: true },
      );
    }

    if (res.status === 429) {
      const retryAfterMs = parseRetryAfterMs(res.headers, getNow()) ?? DEFAULT_RATE_LIMIT_DELAY_MS;
      throw new DingTalkProtocolError('rate_limited', 'DingTalk sessionWebhook rate limited', {
        status: 429,
        retryable: true,
        retryAfterMs,
      });
    }
    if (res.ok) {
      const trimmedBody = res.body.trim();
      const parsed = parseJsonBody(res.body);
      if (trimmedBody === '' || (parsed !== null && !hasApiErrorBody(parsed))) {
        return 'webhook';
      }
      if (parsed !== null) {
        const { code, message } = extractApiError(parsed, res.status);
        if (code && RATE_LIMIT_CODES.has(code)) {
          const retryAfterMs =
            parseRetryAfterMs(res.headers, getNow()) ?? DEFAULT_RATE_LIMIT_DELAY_MS;
          throw new DingTalkProtocolError(
            'rate_limited',
            `DingTalk sessionWebhook rate limited: ${message}`,
            {
              code,
              status: res.status,
              retryable: true,
              retryAfterMs,
            },
          );
        }
      }
    } else if (res.status >= 500 || res.status === 408) {
      throw classifyHttpError(res, 'token_api', getNow());
    }
  }

  const robotCode = replyTarget.robotCode || clientId;
  const endpoint =
    replyTarget.chatType === 'group'
      ? `${apiBaseUrl}/v1.0/robot/groupMessages/send`
      : `${apiBaseUrl}/v1.0/robot/oToMessages/batchSend`;
  const payload =
    replyTarget.chatType === 'group'
      ? {
          robotCode,
          openConversationId: replyTarget.conversationId,
          msgKey: 'sampleText',
          msgParam: JSON.stringify({ content }),
        }
      : {
          robotCode,
          userIds: [replyTarget.senderStaffId || replyTarget.senderId],
          msgKey: 'sampleText',
          msgParam: JSON.stringify({ content }),
        };

  for (let attempt = 0; attempt < 2; attempt += 1) {
    const token = await tokenManager.getToken(attempt > 0);
    let res: HttpFetchResponse;
    try {
      res = await http.fetch({
        url: endpoint,
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          Accept: 'application/json',
          'x-acs-dingtalk-access-token': token,
        },
        body: JSON.stringify(payload),
        timeoutMs: options?.timeoutMs,
      });
    } catch (error) {
      throw new DingTalkProtocolError(
        'http_error',
        `DingTalk OpenAPI send failed: ${error instanceof Error ? error.message : String(error)}`,
        { retryable: true },
      );
    }

    const parsed = parseJsonBody(res.body);
    if (!res.ok) {
      const err = classifyHttpError(res, 'token_api', getNow());
      if (err.kind === 'token_expired' && attempt === 0) {
        tokenManager.invalidate();
        continue;
      }
      throw err;
    }

    if (hasApiErrorBody(parsed)) {
      const err = classifyHttpError({ ...res, status: 400, ok: false }, 'token_api', getNow());
      if (err.kind === 'token_expired' && attempt === 0) {
        tokenManager.invalidate();
        continue;
      }
      throw err;
    }

    if (replyTarget.chatType === 'p2p' && parsed) {
      const flowControlled = Array.isArray(parsed.flowControlledStaffIdList)
        ? parsed.flowControlledStaffIdList.filter(
            (v): v is string => typeof v === 'string' && v.trim().length > 0,
          )
        : [];
      if (flowControlled.length > 0) {
        const retryAfterMs =
          parseRetryAfterMs(res.headers, getNow()) ?? DEFAULT_RATE_LIMIT_DELAY_MS;
        throw new DingTalkProtocolError(
          'rate_limited',
          `DingTalk batchSend flow-controlled target: ${flowControlled.join(',')}`,
          {
            code: 'flow_controlled',
            status: res.status,
            retryable: true,
            retryAfterMs,
          },
        );
      }
      const invalidStaff = Array.isArray(parsed.invalidStaffIdList)
        ? parsed.invalidStaffIdList.filter(
            (v): v is string => typeof v === 'string' && v.trim().length > 0,
          )
        : [];
      if (invalidStaff.length > 0) {
        throw new DingTalkProtocolError(
          'api_error',
          `DingTalk batchSend invalid target staff ID: ${invalidStaff.join(',')}`,
          {
            code: 'invalid_staff_id',
            status: res.status,
            retryable: false,
          },
        );
      }
    }
    return 'openapi';
  }

  throw new DingTalkProtocolError('token_expired', 'DingTalk access token refresh exhausted', {
    retryable: true,
  });
}

export class BoundedDedupCache {
  private readonly seen = new Set<string>();

  constructor(private readonly maxEntries = MAX_SEEN_MESSAGE_IDS) {}

  has(key: string): boolean {
    return Boolean(key && this.seen.has(key));
  }

  add(key: string): void {
    if (!key) return;
    if (this.seen.has(key)) {
      this.seen.delete(key);
    }
    this.seen.add(key);
    while (this.seen.size > this.maxEntries) {
      const oldest = this.seen.values().next().value;
      if (oldest === undefined) break;
      this.seen.delete(oldest);
    }
  }

  size(): number {
    return this.seen.size;
  }

  clear(): void {
    this.seen.clear();
  }
}

export function decodeUtf8Bytes(bytes: Uint8Array): string {
  return textDecoder.decode(bytes);
}
