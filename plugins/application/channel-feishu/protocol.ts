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

import {
  FEISHU_DEFAULT_BASE_URL,
  LARK_DEFAULT_BASE_URL,
  type FeishuChatScope,
  type FeishuDomain,
} from './contract.js';

import { base64ToBytes, bytesToBase64 } from './pbbp2.js';

export const DEFAULT_MAX_OUTBOUND_CODE_POINTS = 4_000;
export const MAX_INBOUND_UTF8_BYTES = 64 * 1024;
export const FEISHU_MAX_MEDIA_BYTES = 20 * 1024 * 1024;
export const FEISHU_MAX_IMAGE_BYTES = 10 * 1024 * 1024;
export const MAX_DIAGNOSTIC_UTF8_BYTES = 512;
export const DEFAULT_PING_INTERVAL_SECONDS = 120;
export const DEFAULT_TOKEN_REFRESH_MARGIN_MS = 300_000;
export const MAX_FEISHU_UUID_LENGTH = 50;
export const PAIRING_GUIDANCE_TEXT =
  'Your account is not paired with Maka yet. Please approve this sender in Maka Settings → Channels → Feishu / Lark, then send your message again.';

const TOKEN_INVALID_CODES = new Set([99991661, 99991663, 99991664, 99991668, 99991671]);
const RETRYABLE_API_CODES = new Set([1, 99991400, 99991403, 1000040343]);
const AUTH_API_CODES = new Set([10003, 10014, 20004, 1000040345, 1000040346]);
const FALLBACK_REPLY_CODES = new Set([230001, 230002, 230011]);

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder('utf-8', { fatal: true });
const isRecord = (v: unknown): v is Record<string, unknown> =>
  v !== null && typeof v === 'object' && !Array.isArray(v);

export interface HttpFetchRequest {
  url: string;
  method?: string;
  headers?: Record<string, string>;
  body?: string | null;
  bodyBinary?: boolean;
  responseBinary?: boolean;
  maxResponseBytes?: number;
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
export type FeishuProtocolErrorKind =
  | 'invalid_config'
  | 'http_error'
  | 'auth_error'
  | 'token_expired'
  | 'api_error'
  | 'protocol';

export class FeishuProtocolError extends Error {
  readonly kind: FeishuProtocolErrorKind;
  readonly code?: number;
  readonly retryable: boolean;

  constructor(
    kind: FeishuProtocolErrorKind,
    message: string,
    options?: { code?: number; retryable?: boolean },
  ) {
    super(message);
    this.name = 'FeishuProtocolError';
    this.kind = kind;
    this.code = options?.code;
    this.retryable = options?.retryable ?? false;
  }
}

export interface FeishuConfigFields {
  label: string;
  appId: string;
  domain: FeishuDomain;
  baseUrl: string;
  chatScope: FeishuChatScope;
}
export interface ParsedFeishuAccountConfig {
  label?: string;
  appId: string;
  domain: FeishuDomain;
  baseUrl: string;
  customBaseUrl?: string;
  chatScope: FeishuChatScope;
}
export interface FeishuClientConfig {
  pingIntervalSeconds: number;
  reconnectIntervalSeconds: number;
  reconnectNonceSeconds: number;
  reconnectCount: number;
}
export interface FeishuWsEndpoint {
  url: string;
  serviceId: number;
  clientConfig: FeishuClientConfig;
}
export interface FeishuBotInfo {
  botName: string;
  botOpenId: string;
}
export interface FeishuReplyTarget {
  chatId: string;
  receiveIdType: 'chat_id';
  messageId?: string;
  chatType?: 'p2p' | 'group';
}
export interface FeishuMention {
  key?: string;
  id?: { open_id?: string; union_id?: string; user_id?: string };
  name?: string;
}
export type FeishuMediaKind = 'image' | 'audio' | 'video' | 'file';

export interface FeishuInboundMedia {
  resourceType: 'image' | 'file';
  fileKey: string;
  name: string;
  mimeType: string;
  kind: FeishuMediaKind;
}

export interface ParsedFeishuInboundMessage {
  eventId: string;
  messageId: string;
  chatId: string;
  chatType: 'p2p' | 'group';
  senderId: string;
  text: string;
  media?: FeishuInboundMedia[];
  replyTarget: FeishuReplyTarget;
}

const stripHost = (h: string) => {
  const s = h.toLowerCase();
  return (s.startsWith('[') && s.endsWith(']') ? s.slice(1, -1) : s).replace(/\.+$/, '');
};

const isLoopbackHost = (host: string) => {
  const h = stripHost(host);
  return h === 'localhost' || h.endsWith('.localhost') || h === '127.0.0.1' || h === '::1';
};

function isBlockedIpv4(ip: string): boolean {
  const parts = ip.split('.');
  if (parts.length !== 4 || parts.some((p) => !/^\d{1,3}$/.test(p))) return false;
  const nums = parts.map((p) => Number.parseInt(p, 10));
  return (
    nums.some((n) => n > 255) ||
    nums[0] === 127 ||
    nums[0] === 0 ||
    (nums[0] === 169 && nums[1] === 254)
  );
}

/** Rejects loopback (127/8, ::1, localhost), unspecified (0.0.0.0, ::), and link-local/metadata (169.254/16, fe80::/10). */
export function isBlockedHost(hostname: string): boolean {
  const h = stripHost(hostname);
  if (!h || h === 'localhost' || h.endsWith('.localhost') || isBlockedIpv4(h)) return true;
  if (h === '::' || h === '::1' || h === '0:0:0:0:0:0:0:0' || h === '0:0:0:0:0:0:0:1') return true;
  if (/^fe[89ab][0-9a-f]:/i.test(h)) return true;
  const dotted = /^::ffff:(\d+\.\d+\.\d+\.\d+)$/i.exec(h);
  if (dotted && isBlockedIpv4(dotted[1]!)) return true;
  const hex = /^::ffff:([0-9a-f]{1,4}):([0-9a-f]{1,4})$/i.exec(h);
  if (hex) {
    const hi = Number.parseInt(hex[1]!, 16);
    const lo = Number.parseInt(hex[2]!, 16);
    if (isBlockedIpv4(`${(hi >>> 8) & 255}.${hi & 255}.${(lo >>> 8) & 255}.${lo & 255}`))
      return true;
  }
  return false;
}

function validateRemoteUrl(
  raw: string,
  spec: {
    kind: 'invalid_config' | 'protocol';
    secure: 'https:' | 'wss:';
    loopback: 'http:' | 'ws:';
    disallowQuery?: boolean;
    domain?: FeishuDomain;
    allowLoopbackHttp?: boolean;
  },
): URL {
  const trimmed = raw.trim();
  if (!trimmed)
    throw new FeishuProtocolError(spec.kind, 'URL is required', {
      retryable: spec.kind === 'protocol',
    });
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    throw new FeishuProtocolError(spec.kind, 'Invalid URL', {
      retryable: spec.kind === 'protocol',
    });
  }
  if (parsed.username || parsed.password) {
    throw new FeishuProtocolError(spec.kind, 'URL must not embed credentials');
  }
  if (spec.disallowQuery && (parsed.search || parsed.hash)) {
    throw new FeishuProtocolError(spec.kind, 'URL must not contain query parameters or fragments');
  }
  const allowLoopback = spec.allowLoopbackHttp === true && isLoopbackHost(parsed.hostname);
  if (allowLoopback) {
    if (parsed.protocol !== spec.secure && parsed.protocol !== spec.loopback) {
      throw new FeishuProtocolError(spec.kind, `URL must use ${spec.secure}//`);
    }
    return parsed;
  }
  if (parsed.protocol !== spec.secure) {
    throw new FeishuProtocolError(spec.kind, `URL must use ${spec.secure}//`);
  }
  if (isBlockedHost(parsed.hostname)) {
    throw new FeishuProtocolError(
      spec.kind,
      'Host is not allowed (loopback, unspecified, or link-local)',
    );
  }
  const h = stripHost(parsed.hostname);
  if (spec.domain === 'feishu' && h !== 'feishu.cn' && !h.endsWith('.feishu.cn')) {
    throw new FeishuProtocolError(spec.kind, 'Feishu endpoint host must match *.feishu.cn');
  }
  if (spec.domain === 'lark' && h !== 'larksuite.com' && !h.endsWith('.larksuite.com')) {
    throw new FeishuProtocolError(spec.kind, 'Lark endpoint host must match *.larksuite.com');
  }
  return parsed;
}

export function normalizeCustomBaseUrl(raw: string, options?: UrlValidationOptions): string {
  const u = validateRemoteUrl(raw, {
    kind: 'invalid_config',
    secure: 'https:',
    loopback: 'http:',
    disallowQuery: true,
    allowLoopbackHttp: options?.allowLoopbackHttp,
  });
  return `${u.origin}${u.pathname.replace(/\/+$/, '')}`;
}

export function resolveFeishuBaseUrl(
  domain: FeishuDomain | string | null | undefined,
  customBaseUrl?: string | null,
  options?: UrlValidationOptions,
): string {
  if (domain === 'lark') return LARK_DEFAULT_BASE_URL;
  if (domain === 'custom') return normalizeCustomBaseUrl(customBaseUrl ?? '', options);
  if (!domain || domain === 'feishu') return FEISHU_DEFAULT_BASE_URL;
  throw new FeishuProtocolError('invalid_config', `Unsupported Feishu domain: ${String(domain)}`);
}

export function validateFeishuWebSocketUrl(
  raw: string,
  options?: UrlValidationOptions & { domain?: FeishuDomain },
): string {
  return validateRemoteUrl(raw, {
    kind: 'protocol',
    secure: 'wss:',
    loopback: 'ws:',
    domain: options?.domain,
    allowLoopbackHttp: options?.allowLoopbackHttp,
  }).toString();
}

export function readFeishuConfigFields(raw: unknown): FeishuConfigFields {
  const cfg = isRecord(raw) ? raw : {};
  const d = typeof cfg.domain === 'string' ? cfg.domain.trim() : 'feishu';
  return {
    label: typeof cfg.label === 'string' ? cfg.label.trim() : '',
    appId: typeof cfg.appId === 'string' ? cfg.appId.trim() : '',
    domain: d === 'lark' || d === 'custom' || d === 'feishu' ? d : 'feishu',
    baseUrl: typeof cfg.baseUrl === 'string' ? cfg.baseUrl.trim() : '',
    chatScope: cfg.chatScope === 'p2p_and_group_mentions' ? 'p2p_and_group_mentions' : 'p2p',
  };
}

export function parseFeishuAccountConfig(
  raw: unknown,
  options?: UrlValidationOptions,
): ParsedFeishuAccountConfig | null {
  if (!isRecord(raw)) return null;
  const f = readFeishuConfigFields(raw);
  if (!f.appId) return null;
  try {
    const baseUrl = resolveFeishuBaseUrl(f.domain, f.baseUrl, options);
    return {
      ...(f.label ? { label: f.label } : {}),
      appId: f.appId,
      domain: f.domain,
      baseUrl,
      ...(f.domain === 'custom' ? { customBaseUrl: baseUrl } : {}),
      chatScope: f.chatScope,
    };
  } catch {
    return null;
  }
}

export function serializeFeishuCredential(appSecret: string): string {
  const trimmed = appSecret.trim();
  if (!trimmed) throw new FeishuProtocolError('invalid_config', 'App Secret must not be empty');
  return JSON.stringify({ version: 1, appSecret: trimmed });
}

export function parseFeishuCredential(raw: string | null | undefined): string | null {
  if (typeof raw !== 'string') return null;
  try {
    const parsed: unknown = JSON.parse(raw);
    if (isRecord(parsed) && typeof parsed.appSecret === 'string' && parsed.appSecret.trim()) {
      return parsed.appSecret.trim();
    }
  } catch {
    // Vault entries must be valid JSON.
  }
  return null;
}

/** Truncates text on Unicode code-point boundaries so its UTF-8 encoding fits within maxBytes. */
export function truncateUtf8Safe(text: string, maxBytes: number = MAX_INBOUND_UTF8_BYTES): string {
  if (maxBytes <= 0 || !text) return '';
  if (textEncoder.encode(text).byteLength <= maxBytes) return text;
  let bytes = 0;
  let cut = 0;
  for (const ch of text) {
    const cp = ch.codePointAt(0)!;
    const chBytes = cp <= 0x7f ? 1 : cp <= 0x7ff ? 2 : cp <= 0xffff ? 3 : 4;
    if (bytes + chBytes > maxBytes) break;
    bytes += chBytes;
    cut += ch.length;
  }
  return text.slice(0, cut);
}

export function redactDiagnostic(
  message: string,
  secrets?: readonly (string | undefined)[],
): string {
  let clean = message.replace(/[\u0000-\u001f\u007f-\u009f]+/g, ' ').trim();
  for (const s of secrets ?? []) {
    if (s && s.length >= 4) clean = clean.split(s).join('[REDACTED]');
  }
  clean = clean
    .replace(/(Bearer\s+)[A-Za-z0-9._~+/=-]+/gi, '$1[REDACTED]')
    .replace(/\bt-[A-Za-z0-9._~+/=-]{8,}/g, 't-[REDACTED]')
    .replace(
      /((?:app_?secret|access_key|token|authorization)\s*[:=]\s*["']?)[^"'\s,&}]+/gi,
      '$1[REDACTED]',
    );
  return textEncoder.encode(clean).byteLength > MAX_DIAGNOSTIC_UTF8_BYTES
    ? `${truncateUtf8Safe(clean, MAX_DIAGNOSTIC_UTF8_BYTES - 3)}...`
    : clean;
}

async function feishuJsonRequest(
  http: HttpClient,
  url: string,
  opts: {
    context: string;
    method?: string;
    headers?: Record<string, string>;
    body?: unknown;
    rawBody?: string;
    bodyBinary?: boolean;
    timeoutMs?: number;
    authEndpoint?: boolean;
  },
): Promise<Record<string, unknown>> {
  const headers: Record<string, string> = { ...(opts.headers ?? {}) };
  let body: string | null = null;
  if (opts.rawBody !== undefined) {
    body = opts.rawBody;
  } else if (opts.body !== undefined) {
    headers['Content-Type'] ??= 'application/json; charset=utf-8';
    body = JSON.stringify(opts.body);
  }
  const res = await http.fetch({
    url,
    method: opts.method ?? 'GET',
    headers,
    body,
    ...(opts.bodyBinary ? { bodyBinary: true } : {}),
    timeoutMs: opts.timeoutMs ?? 15_000,
  });

  let parsed: Record<string, unknown> | null = null;
  try {
    const raw: unknown = JSON.parse(res.body);
    if (isRecord(raw)) parsed = raw;
  } catch {
    // Handled below based on HTTP status.
  }

  const code = typeof parsed?.code === 'number' ? parsed.code : undefined;
  const msg = typeof parsed?.msg === 'string' ? parsed.msg : '';
  const isAuth = opts.authEndpoint === true;

  if (!res.ok) {
    if (isAuth && (res.status === 401 || res.status === 403)) {
      throw new FeishuProtocolError('auth_error', `${opts.context}: HTTP ${res.status}`, {
        code: res.status,
        retryable: false,
      });
    }
    if (!isAuth && (res.status === 401 || (code !== undefined && TOKEN_INVALID_CODES.has(code)))) {
      throw new FeishuProtocolError('token_expired', `${opts.context}: token invalid`, {
        code: code ?? res.status,
        retryable: true,
      });
    }
    const retryable =
      res.status === 408 ||
      res.status === 429 ||
      res.status >= 500 ||
      (code !== undefined && RETRYABLE_API_CODES.has(code));
    const detail =
      code !== undefined ? `code=${code}${msg ? ` ${msg}` : ''}` : `HTTP ${res.status}`;
    throw new FeishuProtocolError('http_error', redactDiagnostic(`${opts.context}: ${detail}`), {
      code: code ?? res.status,
      retryable,
    });
  }

  if (!parsed) {
    throw new FeishuProtocolError('protocol', `${opts.context}: invalid JSON object`, {
      retryable: true,
    });
  }
  if (parsed.code !== undefined && parsed.code !== 0) {
    if (code === undefined || !Number.isInteger(code)) {
      throw new FeishuProtocolError('protocol', `${opts.context}: invalid code`, {
        retryable: true,
      });
    }
    if (!isAuth && TOKEN_INVALID_CODES.has(code)) {
      throw new FeishuProtocolError(
        'token_expired',
        `${opts.context}: token invalid (code=${code})`,
        {
          code,
          retryable: true,
        },
      );
    }
    if (RETRYABLE_API_CODES.has(code)) {
      throw new FeishuProtocolError(
        'api_error',
        redactDiagnostic(`${opts.context}: code=${code}${msg ? ` (${msg})` : ''}`),
        { code, retryable: true },
      );
    }
    throw new FeishuProtocolError(
      isAuth || AUTH_API_CODES.has(code) ? 'auth_error' : 'api_error',
      redactDiagnostic(`${opts.context}: code=${code}${msg ? ` (${msg})` : ''}`),
      { code, retryable: false },
    );
  }
  return parsed;
}

export class TenantTokenManager {
  private readonly baseUrl: string;
  private readonly now: () => number;
  private readonly timeoutMs: number;
  private readonly refreshMarginMs: number;
  private cachedToken: string | null = null;
  private expiresAt = 0;
  private inFlight: Promise<string> | null = null;

  constructor(
    private readonly http: HttpClient,
    baseUrl: string,
    private readonly appId: string,
    private readonly appSecret: string,
    options?: { now?: () => number; timeoutMs?: number; refreshMarginMs?: number },
  ) {
    this.baseUrl = baseUrl.replace(/\/+$/, '');
    this.now = options?.now ?? (() => Date.now());
    this.timeoutMs = options?.timeoutMs ?? 15_000;
    this.refreshMarginMs = options?.refreshMarginMs ?? DEFAULT_TOKEN_REFRESH_MARGIN_MS;
  }

  invalidate(failedToken?: string): void {
    if (failedToken === undefined || this.cachedToken === failedToken) {
      this.cachedToken = null;
      this.expiresAt = 0;
    }
  }

  async getToken(forceRefresh = false): Promise<string> {
    if (!forceRefresh && this.cachedToken && this.now() < this.expiresAt) return this.cachedToken;
    if (forceRefresh) this.invalidate();
    if (this.inFlight) return await this.inFlight;
    const p = this.fetchToken();
    this.inFlight = p;
    try {
      return await p;
    } finally {
      if (this.inFlight === p) this.inFlight = null;
    }
  }

  async withToken<T>(fn: (token: string) => Promise<T>): Promise<T> {
    const token = await this.getToken(false);
    try {
      return await fn(token);
    } catch (error) {
      if (error instanceof FeishuProtocolError && error.kind === 'token_expired') {
        this.invalidate(token);
        return await fn(await this.getToken(false));
      }
      throw error;
    }
  }

  private async fetchToken(): Promise<string> {
    const json = await feishuJsonRequest(
      this.http,
      `${this.baseUrl}/open-apis/auth/v3/tenant_access_token/internal`,
      {
        context: 'tenant_access_token',
        method: 'POST',
        body: { app_id: this.appId, app_secret: this.appSecret },
        timeoutMs: this.timeoutMs,
        authEndpoint: true,
      },
    );
    const token =
      typeof json.tenant_access_token === 'string' ? json.tenant_access_token.trim() : '';
    if (!token)
      throw new FeishuProtocolError('protocol', 'missing tenant_access_token', { retryable: true });
    const expireMs =
      (typeof json.expire === 'number' && Number.isFinite(json.expire) && json.expire > 0
        ? json.expire
        : 7_200) * 1_000;
    this.cachedToken = token;
    this.expiresAt =
      this.now() +
      Math.max(1_000, expireMs - Math.min(this.refreshMarginMs, Math.floor(expireMs / 4)));
    return token;
  }
}

export function parseClientConfig(raw: unknown, fallback?: FeishuClientConfig): FeishuClientConfig {
  const b = fallback ?? {
    pingIntervalSeconds: DEFAULT_PING_INTERVAL_SECONDS,
    reconnectIntervalSeconds: 120,
    reconnectNonceSeconds: 30,
    reconnectCount: -1,
  };
  if (!isRecord(raw)) return { ...b };
  const pos = (v: unknown, d: number) =>
    typeof v === 'number' && Number.isFinite(v) && v > 0 ? v : d;
  return {
    pingIntervalSeconds: pos(raw.PingInterval, b.pingIntervalSeconds),
    reconnectIntervalSeconds: pos(raw.ReconnectInterval, b.reconnectIntervalSeconds),
    reconnectNonceSeconds:
      typeof raw.ReconnectNonce === 'number' &&
      Number.isFinite(raw.ReconnectNonce) &&
      raw.ReconnectNonce >= 0
        ? raw.ReconnectNonce
        : b.reconnectNonceSeconds,
    reconnectCount:
      typeof raw.ReconnectCount === 'number' && Number.isInteger(raw.ReconnectCount)
        ? raw.ReconnectCount
        : b.reconnectCount,
  };
}

export async function fetchWsEndpoint(
  http: HttpClient,
  baseUrl: string,
  appId: string,
  appSecret: string,
  options?: UrlValidationOptions & { domain?: FeishuDomain; timeoutMs?: number },
): Promise<FeishuWsEndpoint> {
  const json = await feishuJsonRequest(
    http,
    `${baseUrl.replace(/\/+$/, '')}/callback/ws/endpoint`,
    {
      context: 'ws_endpoint',
      method: 'POST',
      headers: { locale: 'zh' },
      body: { AppID: appId, AppSecret: appSecret },
      timeoutMs: options?.timeoutMs,
      authEndpoint: true,
    },
  );
  const data = isRecord(json.data) ? json.data : null;
  if (!data || typeof data.URL !== 'string') {
    throw new FeishuProtocolError('protocol', 'ws_endpoint missing data.URL', { retryable: true });
  }
  const url = validateFeishuWebSocketUrl(data.URL, options);
  const rawSid = new URL(url).searchParams.get('service_id');
  const sid = rawSid && /^-?\d+$/.test(rawSid) ? Number.parseInt(rawSid, 10) : 0;
  return {
    url,
    serviceId: Number.isSafeInteger(sid) ? sid : 0,
    clientConfig: parseClientConfig(data.ClientConfig),
  };
}

export async function fetchBotInfo(
  http: HttpClient,
  baseUrl: string,
  tokenManager: TenantTokenManager,
  options?: { timeoutMs?: number },
): Promise<FeishuBotInfo> {
  return await tokenManager.withToken(async (token) => {
    const json = await feishuJsonRequest(
      http,
      `${baseUrl.replace(/\/+$/, '')}/open-apis/bot/v3/info`,
      {
        context: 'bot_info',
        headers: { Authorization: `Bearer ${token}` },
        timeoutMs: options?.timeoutMs,
      },
    );
    const bot = isRecord(json.bot) ? json.bot : {};
    return {
      botName: typeof bot.app_name === 'string' ? bot.app_name.trim() : '',
      botOpenId: typeof bot.open_id === 'string' ? bot.open_id.trim() : '',
    };
  });
}

export function parseReplyTarget(raw: unknown): FeishuReplyTarget | null {
  if (!isRecord(raw)) return null;
  const chatId = typeof raw.chatId === 'string' ? raw.chatId.trim() : '';
  if (!chatId || (raw.receiveIdType !== undefined && raw.receiveIdType !== 'chat_id')) return null;
  const messageId = typeof raw.messageId === 'string' ? raw.messageId.trim() : '';
  const chatType = raw.chatType === 'p2p' || raw.chatType === 'group' ? raw.chatType : undefined;
  return {
    chatId,
    receiveIdType: 'chat_id',
    ...(messageId ? { messageId } : {}),
    ...(chatType ? { chatType } : {}),
  };
}

export async function sendFeishuTextMessage(
  http: HttpClient,
  baseUrl: string,
  tokenManager: TenantTokenManager,
  target: FeishuReplyTarget,
  text: string,
  options?: { replyToMessageId?: string; uuid?: string; timeoutMs?: number },
): Promise<{ messageId?: string }> {
  const cleanBase = baseUrl.replace(/\/+$/, '');
  const uuid = options?.uuid?.slice(0, MAX_FEISHU_UUID_LENGTH);
  const content = JSON.stringify({ text });
  const post = (url: string, body: Record<string, unknown>, context: string) =>
    tokenManager.withToken(async (token) => {
      const json = await feishuJsonRequest(http, url, {
        context,
        method: 'POST',
        headers: { Authorization: `Bearer ${token}` },
        body,
        timeoutMs: options?.timeoutMs,
      });
      const data = isRecord(json.data) ? json.data : null;
      return data && typeof data.message_id === 'string' ? { messageId: data.message_id } : {};
    });

  if (options?.replyToMessageId) {
    try {
      return await post(
        `${cleanBase}/open-apis/im/v1/messages/${encodeURIComponent(options.replyToMessageId)}/reply`,
        { msg_type: 'text', content, ...(uuid ? { uuid } : {}) },
        'im_reply_message',
      );
    } catch (e) {
      if (
        !(
          e instanceof FeishuProtocolError &&
          e.code !== undefined &&
          FALLBACK_REPLY_CODES.has(e.code)
        )
      ) {
        throw e;
      }
    }
  }
  return await post(
    `${cleanBase}/open-apis/im/v1/messages?receive_id_type=${encodeURIComponent(target.receiveIdType)}`,
    { receive_id: target.chatId, msg_type: 'text', content, ...(uuid ? { uuid } : {}) },
    'im_send_message',
  );
}

export const FEISHU_ACK_REACTION_EMOJI_TYPE = 'OnIt';

export async function addFeishuMessageReaction(
  http: HttpClient,
  baseUrl: string,
  tokenManager: TenantTokenManager,
  messageId: string,
  emojiType: string = FEISHU_ACK_REACTION_EMOJI_TYPE,
  options?: { timeoutMs?: number },
): Promise<string | null> {
  const cleanBase = baseUrl.replace(/\/+$/, '');
  return await tokenManager.withToken(async (token) => {
    const json = await feishuJsonRequest(
      http,
      `${cleanBase}/open-apis/im/v1/messages/${encodeURIComponent(messageId)}/reactions`,
      {
        context: 'im_add_reaction',
        method: 'POST',
        headers: { Authorization: `Bearer ${token}` },
        body: { reaction_type: { emoji_type: emojiType } },
        timeoutMs: options?.timeoutMs,
      },
    );
    const data = isRecord(json.data) ? json.data : null;
    const reactionId = typeof data?.reaction_id === 'string' ? data.reaction_id.trim() : '';
    return reactionId || null;
  });
}

export async function deleteFeishuMessageReaction(
  http: HttpClient,
  baseUrl: string,
  tokenManager: TenantTokenManager,
  messageId: string,
  reactionId: string,
  options?: { timeoutMs?: number },
): Promise<void> {
  const cleanBase = baseUrl.replace(/\/+$/, '');
  await tokenManager.withToken(async (token) => {
    await feishuJsonRequest(
      http,
      `${cleanBase}/open-apis/im/v1/messages/${encodeURIComponent(messageId)}/reactions/${encodeURIComponent(reactionId)}`,
      {
        context: 'im_delete_reaction',
        method: 'DELETE',
        headers: { Authorization: `Bearer ${token}` },
        timeoutMs: options?.timeoutMs,
      },
    );
  });
}

function buildFeishuMultipartPayload(
  fields: Record<string, string>,
  file: { field: string; name: string; mimeType: string; bytes: Uint8Array },
): { contentType: string; bodyBase64: string } {
  const boundary = `----MakaFeishuBoundary${crypto.randomUUID().replace(/-/g, '')}`;
  const parts: Uint8Array[] = [];
  const pushStr = (s: string) => parts.push(textEncoder.encode(s));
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
  for (const p of parts) total += p.byteLength;
  const merged = new Uint8Array(total);
  let off = 0;
  for (const p of parts) {
    merged.set(p, off);
    off += p.byteLength;
  }
  return {
    contentType: `multipart/form-data; boundary=${boundary}`,
    bodyBase64: bytesToBase64(merged),
  };
}

export function selectFeishuUploadFileType(name: string, mimeType: string): string {
  const lowerMime = mimeType.toLowerCase();
  const ext = name.split('.').pop()?.toLowerCase() ?? '';
  if (lowerMime === 'audio/opus' || lowerMime === 'audio/ogg' || ext === 'opus') return 'opus';
  if (lowerMime === 'video/mp4' || ext === 'mp4') return 'mp4';
  if (lowerMime === 'application/pdf' || ext === 'pdf') return 'pdf';
  if (ext === 'doc' || ext === 'docx') return 'doc';
  if (ext === 'xls' || ext === 'xlsx') return 'xls';
  if (ext === 'ppt' || ext === 'pptx') return 'ppt';
  return 'stream';
}

export async function downloadFeishuMessageResource(
  http: HttpClient,
  baseUrl: string,
  tokenManager: TenantTokenManager,
  messageId: string,
  media: FeishuInboundMedia,
  options?: { maxBytes?: number; timeoutMs?: number },
): Promise<{ dataBase64: string; mimeType: string }> {
  const cleanBase = baseUrl.replace(/\/+$/, '');
  const maxBytes = options?.maxBytes ?? FEISHU_MAX_MEDIA_BYTES;
  const url = `${cleanBase}/open-apis/im/v1/messages/${encodeURIComponent(messageId)}/resources/${encodeURIComponent(media.fileKey)}?type=${encodeURIComponent(media.resourceType)}`;
  return await tokenManager.withToken(async (token) => {
    const res = await http.fetch({
      url,
      method: 'GET',
      headers: { Authorization: `Bearer ${token}` },
      responseBinary: true,
      maxResponseBytes: maxBytes,
      timeoutMs: options?.timeoutMs ?? 30_000,
    });
    let headerMime = '';
    for (const [k, v] of Object.entries(res.headers)) {
      if (k.toLowerCase() === 'content-type') {
        headerMime = v.split(';')[0]?.trim().toLowerCase() ?? '';
        break;
      }
    }
    if (res.status === 401) {
      throw new FeishuProtocolError('token_expired', 'im_message_resource: HTTP 401', {
        code: 401,
        retryable: true,
      });
    }
    if (!res.ok) {
      if (res.body && res.body.length <= 16_384 && headerMime.includes('json')) {
        try {
          const parsed = JSON.parse(textDecoder.decode(base64ToBytes(res.body)));
          const code =
            isRecord(parsed) && typeof parsed.code === 'number' ? parsed.code : undefined;
          if (code !== undefined && TOKEN_INVALID_CODES.has(code)) {
            throw new FeishuProtocolError(
              'token_expired',
              `im_message_resource: token invalid (code=${code})`,
              { code, retryable: true },
            );
          }
        } catch (err) {
          if (err instanceof FeishuProtocolError) {
            throw err;
          }
        }
      }
      throw new FeishuProtocolError('http_error', `im_message_resource: HTTP ${res.status}`, {
        code: res.status,
        retryable: res.status === 408 || res.status === 429 || res.status >= 500,
      });
    }
    if (!res.body) {
      throw new FeishuProtocolError('http_error', `im_message_resource: HTTP ${res.status}`, {
        code: res.status,
        retryable: false,
      });
    }
    const mimeType =
      headerMime &&
      headerMime.includes('/') &&
      headerMime !== 'application/octet-stream' &&
      !headerMime.startsWith('text/html')
        ? headerMime
        : media.mimeType;
    return { dataBase64: res.body, mimeType };
  });
}

export async function sendFeishuMediaMessage(
  http: HttpClient,
  baseUrl: string,
  tokenManager: TenantTokenManager,
  target: FeishuReplyTarget,
  media: { name: string; mimeType: string; kind: FeishuMediaKind; bytes: Uint8Array },
  options?: { replyToMessageId?: string; uuid?: string; timeoutMs?: number },
): Promise<{ messageId?: string }> {
  const cleanBase = baseUrl.replace(/\/+$/, '');
  const timeoutMs = Math.max(options?.timeoutMs ?? 15_000, 30_000);
  const uuid =
    options?.uuid && options.uuid.trim()
      ? options.uuid.trim().slice(0, MAX_FEISHU_UUID_LENGTH)
      : undefined;

  const isImageUpload =
    media.kind === 'image' &&
    media.bytes.byteLength <= FEISHU_MAX_IMAGE_BYTES &&
    media.mimeType.toLowerCase() !== 'image/svg+xml';

  let msgType: 'image' | 'file';
  let content: string;

  if (isImageUpload) {
    const payload = buildFeishuMultipartPayload(
      { image_type: 'message' },
      { field: 'image', name: media.name, mimeType: media.mimeType, bytes: media.bytes },
    );
    const uploaded = await tokenManager.withToken(async (token) => {
      const json = await feishuJsonRequest(http, `${cleanBase}/open-apis/im/v1/images`, {
        context: 'im_upload_image',
        method: 'POST',
        headers: {
          Authorization: `Bearer ${token}`,
          'Content-Type': payload.contentType,
        },
        rawBody: payload.bodyBase64,
        bodyBinary: true,
        timeoutMs,
      });
      const data = isRecord(json.data) ? json.data : null;
      const imageKey = typeof data?.image_key === 'string' ? data.image_key.trim() : '';
      if (!imageKey) {
        throw new FeishuProtocolError('protocol', 'im_upload_image missing image_key', {
          retryable: true,
        });
      }
      return imageKey;
    });
    msgType = 'image';
    content = JSON.stringify({ image_key: uploaded });
  } else {
    const fileType = selectFeishuUploadFileType(media.name, media.mimeType);
    const payload = buildFeishuMultipartPayload(
      { file_type: fileType, file_name: media.name },
      { field: 'file', name: media.name, mimeType: media.mimeType, bytes: media.bytes },
    );
    const uploaded = await tokenManager.withToken(async (token) => {
      const json = await feishuJsonRequest(http, `${cleanBase}/open-apis/im/v1/files`, {
        context: 'im_upload_file',
        method: 'POST',
        headers: {
          Authorization: `Bearer ${token}`,
          'Content-Type': payload.contentType,
        },
        rawBody: payload.bodyBase64,
        bodyBinary: true,
        timeoutMs,
      });
      const data = isRecord(json.data) ? json.data : null;
      const fileKey = typeof data?.file_key === 'string' ? data.file_key.trim() : '';
      if (!fileKey) {
        throw new FeishuProtocolError('protocol', 'im_upload_file missing file_key', {
          retryable: true,
        });
      }
      return fileKey;
    });
    msgType = 'file';
    content = JSON.stringify({ file_key: uploaded });
  }

  const post = (url: string, body: Record<string, unknown>, context: string) =>
    tokenManager.withToken(async (token) => {
      const json = await feishuJsonRequest(http, url, {
        context,
        method: 'POST',
        headers: { Authorization: `Bearer ${token}` },
        body,
        timeoutMs,
      });
      const data = isRecord(json.data) ? json.data : null;
      return data && typeof data.message_id === 'string' ? { messageId: data.message_id } : {};
    });

  if (options?.replyToMessageId) {
    try {
      return await post(
        `${cleanBase}/open-apis/im/v1/messages/${encodeURIComponent(options.replyToMessageId)}/reply`,
        { msg_type: msgType, content, ...(uuid ? { uuid } : {}) },
        'im_reply_message',
      );
    } catch (e) {
      if (
        !(
          e instanceof FeishuProtocolError &&
          e.code !== undefined &&
          FALLBACK_REPLY_CODES.has(e.code)
        )
      ) {
        throw e;
      }
    }
  }
  return await post(
    `${cleanBase}/open-apis/im/v1/messages?receive_id_type=${encodeURIComponent(target.receiveIdType)}`,
    { receive_id: target.chatId, msg_type: msgType, content, ...(uuid ? { uuid } : {}) },
    'im_send_message',
  );
}

/** Splits outbound text on Unicode code-point boundaries without bisecting surrogate pairs. */
export function splitOutboundText(
  text: string,
  maxCodePoints = DEFAULT_MAX_OUTBOUND_CODE_POINTS,
): string[] {
  const limit = Math.max(1, Math.floor(maxCodePoints));
  const trimmed = text.trim();
  if (!trimmed) return [];
  const pts = Array.from(trimmed);
  if (pts.length <= limit) return [trimmed];
  const out: string[] = [];
  for (let start = 0; start < pts.length; ) {
    if (pts.length - start <= limit) {
      const rest = pts.slice(start).join('').trim();
      if (rest) out.push(rest);
      break;
    }
    const end = start + limit;
    const min = start + Math.floor(limit * 0.6);
    let cut = -1;
    for (const pred of [(c: string) => c === '\n', (c: string) => /^\s$/.test(c)]) {
      for (let i = end; i >= min && cut === -1; i -= 1) if (pred(pts[i - 1]!)) cut = i;
    }
    if (cut === -1) cut = end;
    const piece = pts.slice(start, cut).join('').trim();
    if (piece) out.push(piece);
    start = cut;
    while (start < pts.length && /^\s$/.test(pts[start]!)) start += 1;
  }
  return out;
}

function stripBotMentions(
  text: string,
  mentions?: readonly FeishuMention[],
  botOpenId?: string | null,
): string {
  if (!botOpenId || !mentions?.length) return text.trim();
  let res = text;
  for (const m of mentions) {
    if (m.key && m.id?.open_id === botOpenId) res = res.split(m.key).join(' ');
  }
  return res.replace(/[ \t]{2,}/g, ' ').trim();
}

function extractPostBlock(
  block: Record<string, unknown>,
  mentions?: readonly FeishuMention[],
  botOpenId?: string | null,
): string {
  const botMentionKeys = new Set<string>();
  if (botOpenId && mentions?.length) {
    for (const m of mentions) {
      if (m.key && m.id?.open_id === botOpenId) botMentionKeys.add(m.key);
    }
  }
  const lines: string[] = [];
  if (typeof block.title === 'string' && block.title.trim()) lines.push(block.title.trim());
  for (const para of Array.isArray(block.content) ? block.content : []) {
    if (!Array.isArray(para)) continue;
    const parts: string[] = [];
    for (const n of para) {
      if (!isRecord(n)) continue;
      if (
        (n.tag === 'text' || n.tag === 'code_block' || n.tag === 'md') &&
        typeof n.text === 'string'
      ) {
        parts.push(n.text);
      } else if (n.tag === 'a') {
        const s =
          typeof n.text === 'string' && n.text.trim()
            ? n.text
            : typeof n.href === 'string'
              ? n.href
              : '';
        if (s) parts.push(s);
      } else if (n.tag === 'at') {
        const uid = typeof n.user_id === 'string' ? n.user_id : '';
        const oid = typeof n.open_id === 'string' ? n.open_id : '';
        if (
          botOpenId &&
          (uid === botOpenId ||
            oid === botOpenId ||
            botMentionKeys.has(uid) ||
            botMentionKeys.has(oid))
        ) {
          continue;
        }
        const uname = typeof n.user_name === 'string' ? n.user_name : uid || oid;
        if (uname) parts.push(`@${uname}`);
      }
    }
    const line = parts.join('').trim();
    if (line) lines.push(line);
  }
  return lines.join('\n').trim();
}

export function extractMessageText(
  messageType: string,
  contentJson: string,
  mentions?: readonly FeishuMention[],
  botOpenId?: string | null,
): string {
  let parsed: unknown;
  try {
    parsed = JSON.parse(contentJson);
  } catch {
    return '';
  }
  if (!isRecord(parsed)) return '';
  if (messageType === 'text') {
    return stripBotMentions(
      typeof parsed.text === 'string' ? parsed.text : '',
      mentions,
      botOpenId,
    );
  }
  if (messageType === 'post') {
    const blocks =
      Array.isArray(parsed.content) || typeof parsed.title === 'string'
        ? [parsed]
        : Object.values(parsed).filter((v): v is Record<string, unknown> => isRecord(v));
    for (const block of blocks) {
      const text = extractPostBlock(block, mentions, botOpenId);
      if (text) return stripBotMentions(text, mentions, botOpenId);
    }
  }
  return '';
}

function inferFeishuMimeFromName(name: string): string {
  const ext = name.split('.').pop()?.toLowerCase() ?? '';
  switch (ext) {
    case 'png':
      return 'image/png';
    case 'jpg':
    case 'jpeg':
      return 'image/jpeg';
    case 'webp':
      return 'image/webp';
    case 'gif':
      return 'image/gif';
    case 'pdf':
      return 'application/pdf';
    case 'mp3':
      return 'audio/mpeg';
    case 'wav':
      return 'audio/wav';
    case 'ogg':
    case 'opus':
      return 'audio/opus';
    case 'mp4':
      return 'video/mp4';
    case 'mov':
      return 'video/quicktime';
    case 'txt':
      return 'text/plain';
    case 'json':
      return 'application/json';
    case 'csv':
      return 'text/csv';
    case 'md':
      return 'text/markdown';
    default:
      return 'application/octet-stream';
  }
}

function inferFeishuMediaKind(mimeType: string): FeishuMediaKind {
  const lower = mimeType.toLowerCase();
  if (lower.startsWith('image/')) return 'image';
  if (lower.startsWith('audio/')) return 'audio';
  if (lower.startsWith('video/')) return 'video';
  return 'file';
}

function sanitizeFeishuFileName(raw: unknown, fallback: string): string {
  if (typeof raw !== 'string') return fallback;
  const trimmed = raw.trim().split(/[\\/]/).pop()?.trim();
  if (!trimmed || trimmed.length > 200 || /[\x00-\x1f\x7f]/.test(trimmed)) return fallback;
  return trimmed;
}

function extractMessageMedia(
  messageType: string,
  contentJson: string,
  messageId: string,
): FeishuInboundMedia[] {
  let parsed: unknown;
  try {
    parsed = JSON.parse(contentJson);
  } catch {
    return [];
  }
  if (!isRecord(parsed)) return [];
  const shortId = messageId.slice(-12) || 'msg';

  if (messageType === 'image') {
    const key = typeof parsed.image_key === 'string' ? parsed.image_key.trim() : '';
    if (!key) return [];
    return [
      {
        resourceType: 'image',
        fileKey: key,
        name: `image_${shortId}.png`,
        mimeType: 'image/png',
        kind: 'image',
      },
    ];
  }
  if (messageType === 'audio') {
    const key = typeof parsed.file_key === 'string' ? parsed.file_key.trim() : '';
    if (!key) return [];
    return [
      {
        resourceType: 'file',
        fileKey: key,
        name: `audio_${shortId}.opus`,
        mimeType: 'audio/opus',
        kind: 'audio',
      },
    ];
  }
  if (messageType === 'media') {
    const key = typeof parsed.file_key === 'string' ? parsed.file_key.trim() : '';
    if (!key) return [];
    const name = sanitizeFeishuFileName(parsed.file_name, `video_${shortId}.mp4`);
    return [
      {
        resourceType: 'file',
        fileKey: key,
        name,
        mimeType: 'video/mp4',
        kind: 'video',
      },
    ];
  }
  if (messageType === 'file') {
    const key = typeof parsed.file_key === 'string' ? parsed.file_key.trim() : '';
    if (!key) return [];
    const name = sanitizeFeishuFileName(parsed.file_name, `file_${shortId}`);
    const mimeType = inferFeishuMimeFromName(name);
    return [
      {
        resourceType: 'file',
        fileKey: key,
        name,
        mimeType,
        kind: inferFeishuMediaKind(mimeType),
      },
    ];
  }
  if (messageType === 'post') {
    const blocks =
      Array.isArray(parsed.content) || typeof parsed.title === 'string'
        ? [parsed]
        : Object.values(parsed).filter((v): v is Record<string, unknown> => isRecord(v));
    const media: FeishuInboundMedia[] = [];
    const seen = new Set<string>();
    for (const block of blocks) {
      for (const para of Array.isArray(block.content) ? block.content : []) {
        if (!Array.isArray(para)) continue;
        for (const node of para) {
          if (!isRecord(node) || node.tag !== 'img') continue;
          const key = typeof node.image_key === 'string' ? node.image_key.trim() : '';
          if (!key || seen.has(key)) continue;
          seen.add(key);
          media.push({
            resourceType: 'image',
            fileKey: key,
            name: `image_${shortId}_${media.length + 1}.png`,
            mimeType: 'image/png',
            kind: 'image',
          });
          if (media.length >= 10) return media;
        }
      }
      if (media.length > 0) break;
    }
    return media;
  }
  return [];
}

export const isBotMentioned = (
  mentions?: readonly FeishuMention[],
  botOpenId?: string | null,
): boolean => Boolean(botOpenId && mentions?.some((m) => m.id?.open_id === botOpenId));

export function parseFeishuInboundEvent(
  payloadBytes: Uint8Array,
  chatScope: FeishuChatScope,
  botOpenId?: string | null,
): ParsedFeishuInboundMessage | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(textDecoder.decode(payloadBytes));
  } catch {
    return null;
  }
  if (!isRecord(parsed)) return null;
  const header = isRecord(parsed.header) ? parsed.header : null;
  const event = isRecord(parsed.event) ? parsed.event : null;
  const sender = event && isRecord(event.sender) ? event.sender : null;
  const msg = event && isRecord(event.message) ? event.message : null;
  if (!header || header.event_type !== 'im.message.receive_v1' || !sender || !msg) return null;
  if (sender.sender_type === 'app' || sender.sender_type === 'bot') return null;

  const sids = isRecord(sender.sender_id) ? sender.sender_id : null;
  const openId = typeof sids?.open_id === 'string' ? sids.open_id.trim() : '';
  const senderId =
    openId ||
    (typeof sids?.user_id === 'string' ? sids.user_id.trim() : '') ||
    (typeof sids?.union_id === 'string' ? sids.union_id.trim() : '');
  const messageId = typeof msg.message_id === 'string' ? msg.message_id.trim() : '';
  const chatId = typeof msg.chat_id === 'string' ? msg.chat_id.trim() : '';
  const chatType = msg.chat_type === 'p2p' ? 'p2p' : msg.chat_type === 'group' ? 'group' : null;
  const contentJson = typeof msg.content === 'string' ? msg.content : '';
  if (
    !senderId ||
    (botOpenId && openId === botOpenId) ||
    !messageId ||
    !chatId ||
    !chatType ||
    !contentJson
  ) {
    return null;
  }

  const mentions = Array.isArray(msg.mentions)
    ? (msg.mentions.filter(isRecord) as FeishuMention[])
    : [];
  if (
    chatType === 'group' &&
    (chatScope !== 'p2p_and_group_mentions' || !isBotMentioned(mentions, botOpenId))
  ) {
    return null;
  }
  const messageType = typeof msg.message_type === 'string' ? msg.message_type.trim() : '';
  const text = extractMessageText(messageType, contentJson, mentions, botOpenId);
  const media = extractMessageMedia(messageType, contentJson, messageId);
  if (!text && media.length === 0) return null;

  const eventId =
    typeof header.event_id === 'string' && header.event_id.trim()
      ? header.event_id.trim()
      : messageId;
  return {
    eventId,
    messageId,
    chatId,
    chatType,
    senderId,
    text,
    ...(media.length > 0 ? { media } : {}),
    replyTarget: { chatId, receiveIdType: 'chat_id', messageId, chatType },
  };
}

interface PendingGroup {
  sum: number;
  parts: (Uint8Array | undefined)[];
  received: number;
  bytes: number;
  createdAt: number;
}

export class FrameReassembler {
  private readonly maxPending: number;
  private readonly maxChunks: number;
  private readonly maxMessageBytes: number;
  private readonly maxTotalBytes: number;
  private readonly ttlMs: number;
  private readonly now: () => number;
  private readonly groups = new Map<string, PendingGroup>();
  private bufferedBytes = 0;

  constructor(options?: {
    maxPending?: number;
    maxChunks?: number;
    maxMessageBytes?: number;
    maxTotalBytes?: number;
    ttlMs?: number;
    now?: () => number;
  }) {
    this.maxPending = options?.maxPending ?? 128;
    this.maxChunks = options?.maxChunks ?? 64;
    this.maxMessageBytes = options?.maxMessageBytes ?? 4 * 1024 * 1024;
    this.maxTotalBytes = options?.maxTotalBytes ?? 16 * 1024 * 1024;
    this.ttlMs = options?.ttlMs ?? 30_000;
    this.now = options?.now ?? (() => Date.now());
  }

  totalBufferedBytes = () => this.bufferedBytes;

  private remove(key: string): void {
    const g = this.groups.get(key);
    if (g) {
      this.bufferedBytes = Math.max(0, this.bufferedBytes - g.bytes);
      this.groups.delete(key);
    }
  }

  private evictOldest(exclude?: string): boolean {
    for (const k of this.groups.keys()) {
      if (k !== exclude) {
        this.remove(k);
        return true;
      }
    }
    return false;
  }

  push(id: string, sum: number, seq: number, payload: Uint8Array): Uint8Array | null {
    if (sum <= 1) return payload.byteLength <= this.maxMessageBytes ? payload : null;
    if (
      !id ||
      !Number.isInteger(sum) ||
      !Number.isInteger(seq) ||
      sum > this.maxChunks ||
      seq < 0 ||
      seq >= sum
    ) {
      return null;
    }
    if (payload.byteLength > this.maxMessageBytes || payload.byteLength > this.maxTotalBytes)
      return null;

    const cutoff = this.now() - this.ttlMs;
    for (const [k, g] of [...this.groups.entries()]) if (g.createdAt < cutoff) this.remove(k);

    let g = this.groups.get(id);
    if (g && g.sum !== sum) {
      this.remove(id);
      g = undefined;
    }
    if (!g) {
      while (this.groups.size >= this.maxPending && this.evictOldest()) {}
      g = { sum, parts: new Array(sum), received: 0, bytes: 0, createdAt: this.now() };
      this.groups.set(id, g);
    }

    if (g.parts[seq] === undefined) {
      if (g.bytes + payload.byteLength > this.maxMessageBytes) {
        this.remove(id);
        return null;
      }
      while (
        this.bufferedBytes + payload.byteLength > this.maxTotalBytes &&
        this.evictOldest(id)
      ) {}
      if (this.bufferedBytes + payload.byteLength > this.maxTotalBytes) {
        this.remove(id);
        return null;
      }
      g.parts[seq] = payload;
      g.received += 1;
      g.bytes += payload.byteLength;
      this.bufferedBytes += payload.byteLength;
    }
    if (g.received < g.sum) return null;

    const merged = new Uint8Array(g.bytes);
    let off = 0;
    for (const part of g.parts) {
      if (!part) {
        this.remove(id);
        return null;
      }
      merged.set(part, off);
      off += part.byteLength;
    }
    this.remove(id);
    return merged;
  }

  clear(): void {
    this.groups.clear();
    this.bufferedBytes = 0;
  }
}

export class BoundedDedupCache {
  private readonly seen = new Set<string>();
  constructor(private readonly maxEntries = 1024) {}

  has(key: string): boolean {
    return this.seen.has(key);
  }

  add(key: string): void {
    if (!key) return;
    this.seen.add(key);
    while (this.seen.size > this.maxEntries) {
      const oldest = this.seen.values().next().value;
      if (oldest === undefined) break;
      this.seen.delete(oldest);
    }
  }

  clear(): void {
    this.seen.clear();
  }
}
