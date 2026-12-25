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

import { SLACK_DEFAULT_API_BASE_URL, type SlackChatScope } from './contract.js';

export const SLACK_MAX_OUTBOUND_CODE_POINTS = 3_900;
export const SLACK_MAX_INBOUND_UTF8_BYTES = 64 * 1024;
export const SLACK_MAX_DIAGNOSTIC_UTF8_BYTES = 512;
export const SLACK_MAX_IDENTIFIER_UTF8_BYTES = 512;
export const SLACK_MAX_REPLY_TARGET_UTF8_BYTES = 4 * 1024;
export const SLACK_MAX_TOKEN_UTF8_BYTES = 512;
export const SLACK_MAX_SEEN_EVENT_IDS = 1_024;
export const SLACK_PAIRING_GUIDANCE_TEXT =
  'Your account is not paired with Maka yet. Please approve this sender in Maka Settings → Channels → Slack, then send your message again.';

export const SLACK_FATAL_AUTH_ERRORS = new Set<string>([
  'invalid_auth',
  'not_authed',
  'token_revoked',
  'token_expired',
  'account_inactive',
  'missing_scope',
  'not_allowed_token_type',
  'app_disabled',
  'invalid_app_id',
  'ekm_access_denied',
  'org_login_required',
  'team_access_not_granted',
]);

const SLACK_RETRYABLE_ERRORS = new Set<string>([
  'ratelimited',
  'internal_error',
  'service_unavailable',
  'fatal_error',
  'request_timeout',
]);

const RESERVED_LOCAL_SUFFIXES = [
  '.localhost',
  '.local',
  '.internal',
  '.home.arpa',
  '.lan',
  '.localdomain',
  '.arpa',
] as const;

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

export type SlackProtocolErrorKind =
  | 'invalid_config'
  | 'auth_error'
  | 'rate_limited'
  | 'http_error'
  | 'api_error'
  | 'protocol';

export class SlackProtocolError extends Error {
  readonly kind: SlackProtocolErrorKind;
  readonly slackError?: string;
  readonly status?: number;
  readonly retryable: boolean;
  readonly retryAfterSeconds: number | null;

  constructor(
    kind: SlackProtocolErrorKind,
    message: string,
    options?: {
      slackError?: string;
      status?: number;
      retryable?: boolean;
      retryAfterSeconds?: number | null;
    },
  ) {
    super(message);
    this.name = 'SlackProtocolError';
    this.kind = kind;
    this.slackError = options?.slackError;
    this.status = options?.status;
    this.retryable = options?.retryable ?? false;
    this.retryAfterSeconds = options?.retryAfterSeconds ?? null;
  }
}

export interface SlackCredentials {
  botToken: string;
  appToken: string;
}

export interface SlackConfigFields {
  label: string;
  apiBaseUrl: string;
  chatScope: SlackChatScope;
}

export interface ParsedSlackAccountConfig {
  label?: string;
  apiBaseUrl: string;
  customApiBaseUrl?: string;
  chatScope: SlackChatScope;
}

export interface SlackBotIdentity {
  botUserId: string;
  botName: string;
  teamName: string;
  teamId: string;
  botId?: string;
}

export type SlackChannelType = 'im' | 'channel' | 'group' | 'mpim';

export interface SlackReplyTarget {
  kind: 'slack';
  channel: string;
  channelType: SlackChannelType;
  threadTs?: string;
  messageTs?: string;
}

export interface ParsedSlackInboundMessage {
  eventId: string | null;
  channel: string;
  channelType: SlackChannelType;
  ts: string;
  threadTs?: string;
  conversationId: string;
  senderId: string;
  externalMessageId: string;
  text: string;
  replyTarget: SlackReplyTarget;
}

export type SocketModeEnvelope =
  | {
      kind: 'hello';
      numConnections?: number;
      approximateConnectionTimeSeconds?: number;
    }
  | {
      kind: 'disconnect';
      reason: string;
    }
  | {
      kind: 'events_api';
      envelopeId: string | null;
      payload: unknown;
      retryAttempt?: number;
    }
  | {
      kind: 'other';
      type: string;
      envelopeId: string | null;
    };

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

function utf8CharStep(text: string, index: number): { units: number; bytes: number } {
  const code = text.charCodeAt(index);
  if (code <= 0x7f) return { units: 1, bytes: 1 };
  if (code <= 0x7ff) return { units: 1, bytes: 2 };
  if (code >= 0xd800 && code <= 0xdbff && index + 1 < text.length) {
    const low = text.charCodeAt(index + 1);
    if (low >= 0xdc00 && low <= 0xdfff) {
      return { units: 2, bytes: 4 };
    }
  }
  return { units: 1, bytes: 3 };
}

export function truncateUtf8Safe(text: string, maxBytes: number): string {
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

const stripHost = (host: string): string => {
  const s = host.toLowerCase();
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
  return (
    nums.some((n) => n > 255) ||
    nums[0] === 127 ||
    nums[0] === 0 ||
    (nums[0] === 169 && nums[1] === 254)
  );
}

/** Rejects loopback, unspecified, link-local/metadata, and reserved local DNS suffixes. */
export function isBlockedHost(hostname: string): boolean {
  const h = stripHost(hostname);
  if (!h || h === 'localhost' || isBlockedIpv4(h)) return true;
  if (RESERVED_LOCAL_SUFFIXES.some((suffix) => h.endsWith(suffix))) return true;
  if (h === '::' || h === '::1' || h === '0:0:0:0:0:0:0:0' || h === '0:0:0:0:0:0:0:1') return true;
  if (/^fe[89ab][0-9a-f]:/i.test(h)) return true;
  const dotted = /^::ffff:(\d+\.\d+\.\d+\.\d+)$/i.exec(h);
  if (dotted && isBlockedIpv4(dotted[1]!)) return true;
  const hex = /^::ffff:([0-9a-f]{1,4}):([0-9a-f]{1,4})$/i.exec(h);
  if (hex) {
    const hi = Number.parseInt(hex[1]!, 16);
    const lo = Number.parseInt(hex[2]!, 16);
    if (isBlockedIpv4(`${(hi >>> 8) & 255}.${hi & 255}.${(lo >>> 8) & 255}.${lo & 255}`)) {
      return true;
    }
  }
  return false;
}

function isSlackDomain(host: string): boolean {
  const h = stripHost(host);
  return h === 'slack.com' || h.endsWith('.slack.com');
}

export function normalizeSlackApiBaseUrl(
  raw: string | null | undefined,
  options?: UrlValidationOptions,
): string {
  const trimmed = typeof raw === 'string' ? raw.trim() : '';
  if (!trimmed) return SLACK_DEFAULT_API_BASE_URL;

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    throw new SlackProtocolError('invalid_config', 'Invalid Slack API base URL');
  }
  if (parsed.username || parsed.password) {
    throw new SlackProtocolError('invalid_config', 'Slack API base URL must not embed credentials');
  }
  if (parsed.search || parsed.hash) {
    throw new SlackProtocolError(
      'invalid_config',
      'Slack API base URL must not contain query parameters or fragments',
    );
  }
  const allowLoopback = options?.allowLoopbackHttp === true && isLoopbackHost(parsed.hostname);
  if (allowLoopback) {
    if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') {
      throw new SlackProtocolError('invalid_config', 'Slack API base URL must use https://');
    }
  } else {
    if (parsed.protocol !== 'https:') {
      throw new SlackProtocolError('invalid_config', 'Slack API base URL must use https://');
    }
    if (isBlockedHost(parsed.hostname)) {
      throw new SlackProtocolError(
        'invalid_config',
        'Slack API base URL host is not allowed (loopback, local, or link-local)',
      );
    }
  }
  return `${parsed.origin}${parsed.pathname.replace(/\/+$/, '')}`;
}

export function validateSocketModeUrl(
  raw: string,
  apiBaseUrl: string,
  options?: UrlValidationOptions,
): string {
  const trimmed = raw.trim();
  if (!trimmed) {
    throw new SlackProtocolError('protocol', 'Socket Mode URL is missing', { retryable: true });
  }
  let wsUrl: URL;
  try {
    wsUrl = new URL(trimmed);
  } catch {
    throw new SlackProtocolError('protocol', 'Invalid Socket Mode URL', { retryable: true });
  }
  if (wsUrl.username || wsUrl.password) {
    throw new SlackProtocolError('protocol', 'Socket Mode URL must not embed credentials');
  }

  let apiHost: string;
  try {
    apiHost = stripHost(new URL(apiBaseUrl).hostname);
  } catch {
    throw new SlackProtocolError('invalid_config', 'Invalid Slack API base URL');
  }

  const wsHost = stripHost(wsUrl.hostname);
  const allowLoopback =
    options?.allowLoopbackHttp === true && isLoopbackHost(apiHost) && isLoopbackHost(wsHost);
  if (allowLoopback) {
    if (wsUrl.protocol !== 'wss:' && wsUrl.protocol !== 'ws:') {
      throw new SlackProtocolError('protocol', 'Socket Mode URL must use wss://');
    }
    return wsUrl.toString();
  }

  if (wsUrl.protocol !== 'wss:') {
    throw new SlackProtocolError('protocol', 'Socket Mode URL must use wss://');
  }
  if (isBlockedHost(wsHost)) {
    throw new SlackProtocolError('protocol', 'Socket Mode URL host is not allowed');
  }

  if (isSlackDomain(apiHost)) {
    if (!isSlackDomain(wsHost)) {
      throw new SlackProtocolError('protocol', 'Socket Mode URL must target *.slack.com');
    }
  } else if (wsHost !== apiHost && !wsHost.endsWith(`.${apiHost}`)) {
    throw new SlackProtocolError(
      'protocol',
      'Socket Mode URL host must match configured custom API base URL',
    );
  }
  return wsUrl.toString();
}

export function normalizeSlackToken(raw: unknown): string | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (/[\s\u0000-\u001f\u007f]/.test(trimmed)) return null;
  if (utf8ByteLength(trimmed) > SLACK_MAX_TOKEN_UTF8_BYTES) return null;
  return trimmed;
}

export function serializeSlackCredentials(creds: SlackCredentials): string {
  const botToken = normalizeSlackToken(creds.botToken);
  const appToken = normalizeSlackToken(creds.appToken);
  if (!botToken || !appToken) {
    throw new SlackProtocolError(
      'invalid_config',
      'Both Bot Token and App-Level Token are required',
    );
  }
  return JSON.stringify({ version: 1, botToken, appToken });
}

export function parseSlackCredentials(raw: unknown): SlackCredentials | null {
  if (typeof raw !== 'string' || !raw.trim()) return null;
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (!isRecord(parsed)) return null;
    const botToken = normalizeSlackToken(parsed.botToken);
    const appToken = normalizeSlackToken(parsed.appToken);
    if (!botToken || !appToken) return null;
    return { botToken, appToken };
  } catch {
    return null;
  }
}

export function normalizeSlackChatScope(raw: unknown): SlackChatScope {
  return raw === 'dm_and_mentions' ? 'dm_and_mentions' : 'dm';
}

export function readSlackConfigFields(raw: unknown): SlackConfigFields {
  const cfg = isRecord(raw) ? raw : {};
  const label = typeof cfg.label === 'string' ? cfg.label.trim() : '';
  const apiBaseUrl = typeof cfg.apiBaseUrl === 'string' ? cfg.apiBaseUrl.trim() : '';
  const chatScope = normalizeSlackChatScope(cfg.chatScope);
  return { label, apiBaseUrl, chatScope };
}

export function parseSlackAccountConfig(
  raw: unknown,
  options?: UrlValidationOptions,
): ParsedSlackAccountConfig | null {
  if (raw !== undefined && raw !== null && !isRecord(raw)) return null;
  const cfg = isRecord(raw) ? raw : {};
  const label = typeof cfg.label === 'string' && cfg.label.trim() ? cfg.label.trim() : undefined;
  const rawBaseUrl = typeof cfg.apiBaseUrl === 'string' ? cfg.apiBaseUrl.trim() : '';
  let apiBaseUrl: string;
  try {
    apiBaseUrl = normalizeSlackApiBaseUrl(rawBaseUrl, options);
  } catch {
    return null;
  }
  const chatScope = normalizeSlackChatScope(cfg.chatScope);
  return {
    ...(label ? { label } : {}),
    apiBaseUrl,
    ...(rawBaseUrl ? { customApiBaseUrl: apiBaseUrl } : {}),
    chatScope,
  };
}

export function redactDiagnostic(
  text: string,
  secrets: ReadonlyArray<string | null | undefined> = [],
): string {
  let out = text;
  for (const secret of secrets) {
    if (secret && secret.length >= 4) {
      out = out.split(secret).join('[REDACTED]');
    }
  }
  out = out.replace(/Bearer\s+[A-Za-z0-9._~+/=-]+/gi, 'Bearer [REDACTED]');
  out = out.replace(/\b(?:xox[a-z]|xapp)-[A-Za-z0-9-]+\b/gi, '[REDACTED]');
  out = out.replace(/([?&]ticket=)[^&\s]+/gi, '$1[REDACTED]');
  out = out.replace(/[\r\n]+/g, ' ').trim();
  return truncateUtf8Safe(out, SLACK_MAX_DIAGNOSTIC_UTF8_BYTES);
}

export class BoundedDedupCache {
  private readonly maxSize: number;
  private readonly keys = new Set<string>();

  constructor(maxSize: number = SLACK_MAX_SEEN_EVENT_IDS) {
    this.maxSize = Math.max(1, maxSize);
  }

  has(key: string): boolean {
    return this.keys.has(key);
  }

  add(key: string): void {
    if (!key) return;
    if (this.keys.has(key)) {
      this.keys.delete(key);
      this.keys.add(key);
      return;
    }
    this.keys.add(key);
    while (this.keys.size > this.maxSize) {
      const oldest = this.keys.values().next().value;
      if (oldest === undefined) break;
      this.keys.delete(oldest);
    }
  }

  get size(): number {
    return this.keys.size;
  }

  clear(): void {
    this.keys.clear();
  }
}

export function splitOutboundText(
  text: string,
  maxCodePoints: number = SLACK_MAX_OUTBOUND_CODE_POINTS,
): string[] {
  if (!text) return [];
  const limit = Math.max(1, Math.floor(maxCodePoints));
  const codePoints = Array.from(text);
  if (codePoints.length <= limit) return [text];

  const chunks: string[] = [];
  let start = 0;
  while (start < codePoints.length) {
    let end = Math.min(start + limit, codePoints.length);
    if (end < codePoints.length) {
      const minBreak = start + Math.floor(limit * 0.5);
      let splitAt = -1;
      for (let i = end; i > minBreak; i -= 1) {
        if (codePoints[i - 1] === '\n') {
          splitAt = i;
          break;
        }
      }
      if (splitAt === -1) {
        for (let i = end; i > minBreak; i -= 1) {
          const ch = codePoints[i - 1];
          if (ch === ' ' || ch === '\t') {
            splitAt = i;
            break;
          }
        }
      }
      if (splitAt !== -1) end = splitAt;
    }
    const piece = codePoints.slice(start, end).join('');
    if (piece.length > 0) chunks.push(piece);
    start = end;
  }
  return chunks;
}

function readHeaderCaseInsensitive(
  headers: Record<string, string> | undefined,
  name: string,
): string | null {
  if (!headers) return null;
  const target = name.toLowerCase();
  for (const [k, v] of Object.entries(headers)) {
    if (k.toLowerCase() === target && typeof v === 'string') {
      return v.trim();
    }
  }
  return null;
}

export function parseRetryAfterSeconds(headers?: Record<string, string>): number | null {
  const raw = readHeaderCaseInsensitive(headers, 'retry-after');
  if (!raw) return null;
  const numeric = Number(raw);
  if (Number.isFinite(numeric) && numeric >= 0) {
    return Math.ceil(numeric);
  }
  return null;
}

export function decodeSlackApiResponse(
  status: number,
  body: string,
  headers?: Record<string, string>,
  secrets: ReadonlyArray<string | null | undefined> = [],
): Record<string, unknown> {
  if (status === 429) {
    const retryAfterSeconds = parseRetryAfterSeconds(headers);
    throw new SlackProtocolError('rate_limited', 'Slack API rate limited (HTTP 429)', {
      slackError: 'ratelimited',
      status: 429,
      retryable: true,
      retryAfterSeconds,
    });
  }

  let parsed: unknown = null;
  if (body.trim().length > 0) {
    try {
      parsed = JSON.parse(body);
    } catch {
      if (status >= 200 && status < 300) {
        throw new SlackProtocolError('protocol', 'Slack API returned invalid JSON', {
          status,
          retryable: true,
        });
      }
    }
  }

  const envelope = isRecord(parsed) ? parsed : null;
  if (status >= 200 && status < 300 && envelope?.ok === true) {
    return envelope;
  }

  const slackError =
    envelope && typeof envelope.error === 'string' && envelope.error.trim().length > 0
      ? envelope.error.trim()
      : undefined;

  if (slackError === 'ratelimited') {
    const retryAfterSeconds = parseRetryAfterSeconds(headers);
    throw new SlackProtocolError('rate_limited', 'Slack API rate limited', {
      slackError,
      status,
      retryable: true,
      retryAfterSeconds,
    });
  }

  if (status === 401 || status === 403 || (slackError && SLACK_FATAL_AUTH_ERRORS.has(slackError))) {
    const detail = slackError ? `slack_auth_error:${slackError}` : `slack_http_${status}`;
    throw new SlackProtocolError('auth_error', redactDiagnostic(detail, secrets), {
      slackError,
      status,
      retryable: false,
    });
  }

  if (status === 408 || status >= 500 || (slackError && SLACK_RETRYABLE_ERRORS.has(slackError))) {
    const detail = slackError ? `slack_api_retryable:${slackError}` : `slack_http_${status}`;
    throw new SlackProtocolError('http_error', redactDiagnostic(detail, secrets), {
      slackError,
      status,
      retryable: true,
    });
  }

  if (slackError) {
    throw new SlackProtocolError(
      'api_error',
      redactDiagnostic(`slack_api_error:${slackError}`, secrets),
      { slackError, status, retryable: false },
    );
  }

  throw new SlackProtocolError('protocol', redactDiagnostic(`slack_http_${status}`, secrets), {
    status,
    retryable: status === 0 || status >= 500,
  });
}

async function callSlackWebApi(
  http: HttpClient,
  apiBaseUrl: string,
  method: string,
  token: string,
  body: Record<string, unknown> | null,
  timeoutMs?: number,
): Promise<Record<string, unknown>> {
  const url = `${apiBaseUrl}/${method}`;
  const headers: Record<string, string> = {
    Authorization: `Bearer ${token}`,
    Accept: 'application/json',
  };
  let serializedBody: string | null = null;
  if (body !== null) {
    headers['Content-Type'] = 'application/json; charset=utf-8';
    serializedBody = JSON.stringify(body);
  }
  const response = await http.fetch({
    url,
    method: 'POST',
    headers,
    body: serializedBody,
    timeoutMs,
  });
  return decodeSlackApiResponse(response.status, response.body, response.headers, [token]);
}

export async function callAuthTest(
  http: HttpClient,
  apiBaseUrl: string,
  botToken: string,
  options?: { timeoutMs?: number },
): Promise<SlackBotIdentity> {
  const data = await callSlackWebApi(
    http,
    apiBaseUrl,
    'auth.test',
    botToken,
    null,
    options?.timeoutMs,
  );
  const botUserId = typeof data.user_id === 'string' ? data.user_id.trim() : '';
  if (!botUserId) {
    throw new SlackProtocolError('protocol', 'Slack auth.test response missing user_id', {
      retryable: true,
    });
  }
  const botName =
    typeof data.user === 'string' && data.user.trim().length > 0 ? data.user.trim() : botUserId;
  const teamName = typeof data.team === 'string' ? data.team.trim() : '';
  const teamId = typeof data.team_id === 'string' ? data.team_id.trim() : '';
  const botId =
    typeof data.bot_id === 'string' && data.bot_id.trim() ? data.bot_id.trim() : undefined;
  return {
    botUserId,
    botName,
    teamName,
    teamId,
    ...(botId ? { botId } : {}),
  };
}

export async function callAppsConnectionsOpen(
  http: HttpClient,
  apiBaseUrl: string,
  appToken: string,
  options?: UrlValidationOptions & { timeoutMs?: number },
): Promise<{ url: string }> {
  const data = await callSlackWebApi(
    http,
    apiBaseUrl,
    'apps.connections.open',
    appToken,
    null,
    options?.timeoutMs,
  );
  const rawUrl = typeof data.url === 'string' ? data.url : '';
  const url = validateSocketModeUrl(rawUrl, apiBaseUrl, {
    allowLoopbackHttp: options?.allowLoopbackHttp,
  });
  return { url };
}

export const SLACK_ACK_REACTION_NAME = 'eyes';

export async function callChatPostMessage(
  http: HttpClient,
  apiBaseUrl: string,
  botToken: string,
  params: { channel: string; text: string; threadTs?: string },
  options?: { timeoutMs?: number },
): Promise<{ ts?: string; channel?: string }> {
  const body: Record<string, unknown> = {
    channel: params.channel,
    text: params.text,
    ...(params.threadTs ? { thread_ts: params.threadTs } : {}),
  };
  const data = await callSlackWebApi(
    http,
    apiBaseUrl,
    'chat.postMessage',
    botToken,
    body,
    options?.timeoutMs,
  );
  return {
    ...(typeof data.ts === 'string' ? { ts: data.ts } : {}),
    ...(typeof data.channel === 'string' ? { channel: data.channel } : {}),
  };
}

export async function callReactionsAdd(
  http: HttpClient,
  apiBaseUrl: string,
  botToken: string,
  params: { channel: string; timestamp: string; name?: string },
  options?: { timeoutMs?: number },
): Promise<void> {
  try {
    await callSlackWebApi(
      http,
      apiBaseUrl,
      'reactions.add',
      botToken,
      {
        channel: params.channel,
        timestamp: params.timestamp,
        name: params.name ?? SLACK_ACK_REACTION_NAME,
      },
      options?.timeoutMs,
    );
  } catch (error) {
    if (error instanceof SlackProtocolError && error.slackError === 'already_reacted') {
      return;
    }
    throw error;
  }
}

export async function callReactionsRemove(
  http: HttpClient,
  apiBaseUrl: string,
  botToken: string,
  params: { channel: string; timestamp: string; name?: string },
  options?: { timeoutMs?: number },
): Promise<void> {
  try {
    await callSlackWebApi(
      http,
      apiBaseUrl,
      'reactions.remove',
      botToken,
      {
        channel: params.channel,
        timestamp: params.timestamp,
        name: params.name ?? SLACK_ACK_REACTION_NAME,
      },
      options?.timeoutMs,
    );
  } catch (error) {
    if (error instanceof SlackProtocolError && error.slackError === 'no_reaction') {
      return;
    }
    throw error;
  }
}

export function buildSocketModeAck(envelopeId: string): string {
  return JSON.stringify({ envelope_id: envelopeId });
}

export function decodeSocketModeEnvelope(rawText: string): SocketModeEnvelope | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(rawText);
  } catch {
    return null;
  }
  if (!isRecord(parsed) || typeof parsed.type !== 'string') return null;

  const envelopeId =
    typeof parsed.envelope_id === 'string' && parsed.envelope_id.trim().length > 0
      ? parsed.envelope_id.trim()
      : null;

  if (parsed.type === 'hello') {
    const numConnections =
      typeof parsed.num_connections === 'number' && Number.isFinite(parsed.num_connections)
        ? parsed.num_connections
        : undefined;
    const debugInfo = isRecord(parsed.debug_info) ? parsed.debug_info : null;
    const approx =
      debugInfo &&
      typeof debugInfo.approximate_connection_time === 'number' &&
      Number.isFinite(debugInfo.approximate_connection_time) &&
      debugInfo.approximate_connection_time > 0
        ? debugInfo.approximate_connection_time
        : undefined;
    return {
      kind: 'hello',
      ...(numConnections !== undefined ? { numConnections } : {}),
      ...(approx !== undefined ? { approximateConnectionTimeSeconds: approx } : {}),
    };
  }

  if (parsed.type === 'disconnect') {
    const reason =
      typeof parsed.reason === 'string' && parsed.reason.trim().length > 0
        ? parsed.reason.trim()
        : 'unknown';
    return { kind: 'disconnect', reason };
  }

  if (parsed.type === 'events_api') {
    const retryAttempt =
      typeof parsed.retry_attempt === 'number' && Number.isInteger(parsed.retry_attempt)
        ? parsed.retry_attempt
        : undefined;
    return {
      kind: 'events_api',
      envelopeId,
      payload: parsed.payload,
      ...(retryAttempt !== undefined ? { retryAttempt } : {}),
    };
  }

  return { kind: 'other', type: parsed.type, envelopeId };
}

function isValidIdentifier(value: string): boolean {
  return (
    value.length > 0 &&
    !/[\u0000-\u001f\u007f]/.test(value) &&
    utf8ByteLength(value) <= SLACK_MAX_IDENTIFIER_UTF8_BYTES
  );
}

function resolveChannelType(rawType: unknown, channelId: string): SlackChannelType {
  if (rawType === 'im' || rawType === 'channel' || rawType === 'group' || rawType === 'mpim') {
    return rawType;
  }
  if (channelId.startsWith('D')) return 'im';
  if (channelId.startsWith('G')) return 'group';
  return 'channel';
}

function escapeRegExp(literal: string): string {
  return literal.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

export function containsBotMention(text: string, botUserId: string | null | undefined): boolean {
  if (!botUserId) return false;
  const re = new RegExp(`<@${escapeRegExp(botUserId)}(?:\\|[^>]*)?>`);
  return re.test(text);
}

export function stripBotMention(text: string, botUserId: string | null | undefined): string {
  if (!botUserId) return text.trim();
  const re = new RegExp(`<@${escapeRegExp(botUserId)}(?:\\|[^>]*)?>`, 'g');
  return text
    .replace(re, ' ')
    .replace(/[ \t]{2,}/g, ' ')
    .trim();
}

export function isChannelMessageNeedingBotUserId(payload: unknown): boolean {
  if (!isRecord(payload) || payload.type !== 'event_callback') return false;
  const event = isRecord(payload.event) ? payload.event : null;
  if (!event) return false;
  if (event.type !== 'message' && event.type !== 'app_mention') return false;
  const channel = typeof event.channel === 'string' ? event.channel.trim() : '';
  if (!channel) return false;
  return resolveChannelType(event.channel_type, channel) !== 'im';
}

export function parseSlackEventsApiPayload(
  payload: unknown,
  chatScope: SlackChatScope,
  botUserId: string | null | undefined,
): ParsedSlackInboundMessage | null {
  if (!isRecord(payload) || payload.type !== 'event_callback') return null;
  const event = isRecord(payload.event) ? payload.event : null;
  if (!event) return null;

  const eventType = typeof event.type === 'string' ? event.type : '';
  if (eventType !== 'message' && eventType !== 'app_mention') return null;

  // Strict loop & noise guards: ignore all bot messages, subtypes (bot_message, message_changed,
  // message_deleted, etc.), missing user, or self-authored messages.
  if (event.bot_id !== undefined && event.bot_id !== null && event.bot_id !== '') return null;
  if (event.bot_profile !== undefined && event.bot_profile !== null) return null;
  if (typeof event.subtype === 'string' && event.subtype.trim().length > 0) return null;

  const senderId = typeof event.user === 'string' ? event.user.trim() : '';
  if (!senderId || !isValidIdentifier(senderId)) return null;
  if (botUserId && senderId === botUserId) return null;

  const channel = typeof event.channel === 'string' ? event.channel.trim() : '';
  const ts = typeof event.ts === 'string' ? event.ts.trim() : '';
  if (!channel || !ts || !isValidIdentifier(channel) || !isValidIdentifier(ts)) return null;

  const channelType = resolveChannelType(event.channel_type, channel);
  const isDm = channelType === 'im';
  const rawText = typeof event.text === 'string' ? event.text : '';

  if (chatScope === 'dm') {
    if (!isDm || eventType !== 'message') return null;
  } else if (!isDm) {
    if (eventType === 'message' && !containsBotMention(rawText, botUserId)) {
      return null;
    }
  }

  const cleanedText = isDm ? rawText.trim() : stripBotMention(rawText, botUserId);
  const boundedText = truncateUtf8Safe(cleanedText, SLACK_MAX_INBOUND_UTF8_BYTES).trim();
  if (!boundedText) return null;

  const rawThreadTs = typeof event.thread_ts === 'string' ? event.thread_ts.trim() : '';
  const threadTs = rawThreadTs && isValidIdentifier(rawThreadTs) ? rawThreadTs : undefined;

  const conversationId = channel;
  const externalMessageId = `${channel}:${ts}`;
  if (!isValidIdentifier(conversationId) || !isValidIdentifier(externalMessageId)) return null;

  const replyTarget: SlackReplyTarget = {
    kind: 'slack',
    channel,
    channelType,
    ...(threadTs ? { threadTs } : {}),
    messageTs: ts,
  };
  if (utf8ByteLength(JSON.stringify(replyTarget)) > SLACK_MAX_REPLY_TARGET_UTF8_BYTES) {
    return null;
  }

  const eventId =
    typeof payload.event_id === 'string' && payload.event_id.trim().length > 0
      ? payload.event_id.trim()
      : null;

  return {
    eventId,
    channel,
    channelType,
    ts,
    ...(threadTs ? { threadTs } : {}),
    conversationId,
    senderId,
    externalMessageId,
    text: boundedText,
    replyTarget,
  };
}

export function parseReplyTarget(raw: unknown): SlackReplyTarget | null {
  if (!isRecord(raw)) return null;
  if (raw.kind !== undefined && raw.kind !== 'slack') return null;
  const channel = typeof raw.channel === 'string' ? raw.channel.trim() : '';
  if (!channel || !isValidIdentifier(channel)) return null;
  const channelType = resolveChannelType(raw.channelType, channel);
  const rawThreadTs = typeof raw.threadTs === 'string' ? raw.threadTs.trim() : '';
  const threadTs = rawThreadTs && isValidIdentifier(rawThreadTs) ? rawThreadTs : undefined;
  const rawMessageTs = typeof raw.messageTs === 'string' ? raw.messageTs.trim() : '';
  const messageTs = rawMessageTs && isValidIdentifier(rawMessageTs) ? rawMessageTs : undefined;
  return {
    kind: 'slack',
    channel,
    channelType,
    ...(threadTs ? { threadTs } : {}),
    ...(messageTs ? { messageTs } : {}),
  };
}
