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

import type { QuickFallback } from '../../../../packages/plugin-sdk/src/workbench-views.js';

export const MAX_CLIPBOARD_INTENT_BYTES = 8 * 1024;

const MIN_TIMESTAMP_SECONDS = 1_000_000_000;
const MAX_TIMESTAMP_SECONDS = 4_102_444_800;
const MIN_TIMESTAMP_MS = MIN_TIMESTAMP_SECONDS * 1000;
const MAX_TIMESTAMP_MS = MAX_TIMESTAMP_SECONDS * 1000;
const MAX_JSON_DEPTH = 8;
const MAX_JSON_NODES = 256;

const CONTROL_CHARS = /[\u0000-\u0008\u000B\u000C\u000E-\u001F]/;

const SENSITIVE_SOURCE_APP_EXACT = new Set([
  '1password',
  'onepassword',
  'bitwarden',
  'keepass',
  'keepassxc',
  'keepassdx',
  'macpass',
  'passwords',
  'keychain',
  'keychain access',
  'keychainaccess',
  'dashlane',
  'lastpass',
  'enpass',
  'protonpass',
  'proton pass',
  'nordpass',
  'keeper',
  'keeper security',
  'keeperpasswordmanager',
  'roboform',
  'strongbox',
  'buttercup',
  'padloc',
  'passbolt',
  'vaultwarden',
  'pwsafe',
  'passwordsafe',
  'password safe',
  'gopass',
  'authy',
  'authy desktop',
  'yubioath',
  'yubioath-desktop',
  'yubico authenticator',
  'ente auth',
  'enteauth',
  'credentialuibroker',
  'vaultcmd',
  'seahorse',
  'kwalletmanager',
  'secrets',
  'pass',
]);

const SENSITIVE_SOURCE_APP_PATTERNS: readonly RegExp[] = [
  /(?:^|[.\s_-])(?:1password|onepassword)(?:$|[.\s_-]|\d)/,
  /(?:^|[.\s_-])bitwarden(?:$|[.\s_-])/,
  /(?:^|[.\s_-])keepass(?:xc|dx)?(?:$|[.\s_-])/,
  /(?:^|[.\s_-])macpass(?:$|[.\s_-])/,
  /^com\.apple\.(?:passwords|keychainaccess|localauthentication)(?:$|\.)/,
  /(?:^|[.\s_-])keychain(?:access)?(?:$|[.\s_-])/,
  /(?:^|[.\s_-])dashlane(?:$|[.\s_-])/,
  /(?:^|[.\s_-])lastpass(?:$|[.\s_-])/,
  /(?:^|[.\s_-])enpass(?:$|[.\s_-])/,
  /(?:^|[.\s_-])proton(?:[\s._-]?mail)?[\s._-]?pass(?:$|[.\s_-])/,
  /(?:^|[.\s_-])nordpass(?:$|[.\s_-])/,
  /(?:^|[.\s_-])keeper(?:security|passwordmanager)(?:$|[.\s_-])/,
  /(?:^|[.\s_-])roboform(?:$|[.\s_-])/,
  /(?:^|[.\s_-])strongbox(?:safe)?(?:$|[.\s_-])/,
  /(?:^|[.\s_-])(?:buttercup|padloc|passbolt|vaultwarden|pwsafe|passwordsafe|gopass)(?:$|[.\s_-])/,
  /(?:^|[.\s_-])(?:authy|yubioath|enteauth)(?:$|[.\s_-])/,
  /(?:^|[.\s_-])2stable\.authenticator(?:$|[.\s_-])/,
  /(?:^|[.\s_-])(?:credentialuibroker|vaultcmd|seahorse|kwalletmanager)(?:$|[.\s_-])/,
  /password[\s._-]?manager/,
];

const SENSITIVE_TEXT_PATTERNS: readonly RegExp[] = [
  /-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----/,
  /\bsk[-_](?:proj-|ant-|live[-_]|test[-_])?[A-Za-z0-9_-]{16,}\b/,
  /\b(?:rk_(?:live|test)|whsec)_[A-Za-z0-9]{16,}\b/,
  /\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b/,
  /\bgithub_pat_[A-Za-z0-9_]{20,}\b/,
  /\b(?:AKIA|ASIA|AIDA|AROA)[0-9A-Z]{16}\b/,
  /\bAIza[0-9A-Za-z_-]{30,}\b/,
  /\bxox[baprs]-[0-9A-Za-z-]{10,}\b/,
  /\bSG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}\b/,
  /\b(?:dop|doo)_v1_[a-f0-9]{32,}\b/i,
  /\bsq0(?:atp|csp)-[A-Za-z0-9_-]{20,}\b/,
  /\bEAAG[A-Za-z0-9]{20,}\b/,
  /\b(?:glpat-[A-Za-z0-9_-]{20,}|npm_[A-Za-z0-9]{20,}|pypi-[A-Za-z0-9_-]{20,}|hf_[A-Za-z0-9]{20,}|lin_api_[A-Za-z0-9]{20,}|sbp_[a-f0-9]{30,})\b/,
  /(?:^|[\s"'`([,;])Bearer\s+[A-Za-z0-9._~+/=-]{12,}/i,
  /(?:^|[\s"'`([,;])Basic\s+[A-Za-z0-9+/=]{16,}/,
  /(?:^|[\s,{'"`([;?&])(?:set-)?cookie['"]?\s*[:=]\s*['"]?[^\s'"`,;()[\]{}]{6,}/i,
  /(?:^|[\s,{'"`([;?&])authorization['"]?\s*[:=]\s*['"]?(?:(?:bearer|basic|token)\s+)?[^\s'"`,;()[\]{}]{8,}/i,
  /\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b/,
  /\b(?:postgres(?:ql)?|mysql|mongodb(?:\+srv)?|redis|amqp|https?):\/\/[^/\s:@]+:[^/\s@]+@/i,
  /(?:^|[\s,{'"`([;?&])(?:[A-Za-z0-9_.-]{1,40}[_-])?(?:api[_-]?key|secret(?:[_-]?(?:access[_-]?)?key)?|access[_-]?token|refresh[_-]?token|id[_-]?token|auth[_-]?token|session[_-]?(?:token|id)|private[_-]?key|client[_-]?secret|password|passwd|passphrase|pwd|credential|connection[_-]?string|card[_-]?number|credit[_-]?card|ssn|otp|totp)(?:[_-][A-Za-z0-9_.-]{1,24})?['"]?\s*[:=]\s*(?:"[^\s"]{6,}"|'[^\s']{6,}'|[^\s'"`,;()[\]{}]{6,})/i,
  /(?:^|[\s,{'"`([;?&])(?:cvv|cvc|otp|totp)['"]?\s*[:=]\s*['"]?[A-Za-z0-9]{3,12}['"]?(?:$|[\s,}'"`)\];&])/i,
  /(?:^|[\s,{'"`([;?&])(?:[A-Za-z0-9_.-]{1,40}[_-]token['"]?\s*[:=]|['"]token['"]\s*[:=]|token\s*=)\s*(?:"[^\s"]{8,}"|'[^\s']{8,}'|[^\s'"`,;()[\]{}]{8,})/i,
  /[?&#](?:access[_-]?token|id[_-]?token|refresh[_-]?token|auth[_-]?token|session[_-]?token|private[_-]?token|reset[_-]?token|api[_-]?key|apikey|token|secret|client[_-]?secret|webhook[_-]?secret|password|passwd|pass|pwd|auth|private[_-]?key|session(?:[_-]?id)?|sid|jwt|sig|signature|x-amz-signature|x-amz-security-token|x-amz-credential|awsaccesskeyid|x-goog-signature|x-goog-credential|code|key|sas)=[^&#\s]{6,}/i,
];

const CREDENTIAL_CONTEXT_KEY =
  /(?:key|secret|token|auth|cred|pass|pwd|sign|sig|cookie|session|bearer|oauth|private|webhook|dsn)/i;
const CREDENTIAL_ASSIGNMENT =
  /(?:^|[\s,{'"`([;?&])([A-Za-z0-9_.-]{2,48})['"]?\s*[:=]\s*['"]?([^\s'"`,;()[\]{}]{16,})['"]?/g;
const URL_CANDIDATE = /(?:https?|wss?):\/\/[^\s'"`<>()[\]{}]+/gi;

const SENSITIVE_URL_EXACT_KEYS = new Set(['pass', 'code', 'key', 'session', 'signature', 'apikey']);
const SENSITIVE_URL_SHORT_SECRET_KEYS = new Set(['pin', 'otp', 'totp', 'mfa', 'cvv', 'cvc']);
const SENSITIVE_URL_KEY_PATTERN = /(?:signature|awsaccesskeyid)/;
const BENIGN_PARAM_LITERALS = /^(?:true|false|yes|no|on|off|null|none|undefined)$/i;

const SENSITIVE_JSON_EXACT_KEYS = new Set([
  'pwd',
  'pin',
  'otp',
  'totp',
  'mfa',
  'auth',
  'dsn',
  'jwt',
  'sas',
  'sig',
  'sid',
]);

const SENSITIVE_JSON_KEY_PATTERN =
  /(?:password|passwd|passphrase|secret|token|api_?key|private_?key|access_?key|session_?key|signing_?key|encryption_?key|master_?key|credential|cookie|authorization|session_?id|connection_?string|bearer|oauth|credit_?card|card_?number|cvv|cvc|ssn)/;

export type ClipboardIntent =
  | {
      readonly kind: 'url';
      readonly fingerprint: string;
      readonly url: string;
      readonly displayHost: string;
      readonly displayPath: string;
    }
  | {
      readonly kind: 'json';
      readonly fingerprint: string;
      readonly formatted: string;
      readonly minified: string;
      readonly rootType: 'object' | 'array';
      readonly entryCount: number;
    }
  | {
      readonly kind: 'timestamp';
      readonly fingerprint: string;
      readonly raw: string;
      readonly unit: 'seconds' | 'milliseconds';
      readonly epochMs: number;
      readonly iso: string;
      readonly local: string;
    }
  | {
      readonly kind: 'error';
      readonly fingerprint: string;
      readonly text: string;
      readonly summary: string;
    };

export function isSensitiveSourceApp(app: string | null | undefined): boolean {
  if (typeof app !== 'string') return false;
  const normalized = app.trim().toLowerCase();
  if (!normalized) return false;
  const base = normalized.replace(/\.(?:exe|app)$/, '');
  if (SENSITIVE_SOURCE_APP_EXACT.has(normalized) || SENSITIVE_SOURCE_APP_EXACT.has(base)) {
    return true;
  }
  return SENSITIVE_SOURCE_APP_PATTERNS.some((pattern) => pattern.test(base));
}

export function canReadClipboardForApp(app: string | null | undefined): boolean {
  if (typeof app !== 'string') return false;
  const trimmed = app.trim();
  return trimmed.length > 0 && !isSensitiveSourceApp(trimmed);
}

function utf8ByteLength(value: string): number {
  let bytes = 0;
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    if (code < 0x80) {
      bytes += 1;
    } else if (code < 0x800) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff && i + 1 < value.length) {
      const next = value.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        i += 1;
        continue;
      }
      bytes += 3;
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

function shannonEntropy(value: string): number {
  if (value.length === 0) return 0;
  const counts = new Map<number, number>();
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    counts.set(code, (counts.get(code) ?? 0) + 1);
  }
  let entropy = 0;
  for (const count of counts.values()) {
    const p = count / value.length;
    entropy -= p * Math.log2(p);
  }
  return entropy;
}

function normalizeKey(key: string): string {
  return key
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '');
}

function isHighEntropyToken(token: string): boolean {
  if (token.length < 32) return false;
  if (
    token.includes('://') ||
    token.startsWith('/') ||
    token.startsWith('~/') ||
    /^[A-Za-z]:\\/.test(token) ||
    /\.[A-Za-z0-9]{1,8}(?::\d+){0,2}$/.test(token) ||
    /^[0-9a-f]+$/i.test(token)
  ) {
    return false;
  }
  return (
    /^[A-Za-z0-9._~+/=-]+$/.test(token) &&
    /[A-Z]/.test(token) &&
    /[a-z]/.test(token) &&
    /[0-9]/.test(token) &&
    shannonEntropy(token) >= 4.2
  );
}

function hasHighEntropyCredential(text: string): boolean {
  CREDENTIAL_ASSIGNMENT.lastIndex = 0;
  for (
    let match = CREDENTIAL_ASSIGNMENT.exec(text);
    match !== null;
    match = CREDENTIAL_ASSIGNMENT.exec(text)
  ) {
    const key = match[1]!;
    const value = match[2]!;
    if (CREDENTIAL_CONTEXT_KEY.test(key) && shannonEntropy(value) >= 3.5) {
      return true;
    }
  }
  for (const token of text.split(/[\s'"`,;()[\]{}]+/)) {
    if (isHighEntropyToken(token)) return true;
  }
  return false;
}

function isSensitiveUrlParamKey(key: string): boolean {
  const underscored = normalizeKey(key);
  if (!underscored) return false;
  if (SENSITIVE_JSON_EXACT_KEYS.has(underscored) || SENSITIVE_URL_EXACT_KEYS.has(underscored)) {
    return true;
  }
  const compact = underscored.replace(/_/g, '');
  return (
    SENSITIVE_JSON_KEY_PATTERN.test(underscored) ||
    SENSITIVE_JSON_KEY_PATTERN.test(compact) ||
    SENSITIVE_URL_KEY_PATTERN.test(underscored) ||
    SENSITIVE_URL_KEY_PATTERN.test(compact)
  );
}

function isSensitiveUrlParamValue(key: string, value: string): boolean {
  if (BENIGN_PARAM_LITERALS.test(value)) return false;
  const underscored = normalizeKey(key);
  if (SENSITIVE_URL_SHORT_SECRET_KEYS.has(underscored)) {
    return value.length >= 3;
  }
  return value.length >= 6;
}

function hasSensitiveSearchParams(params: URLSearchParams, depth: number): boolean {
  for (const [key, value] of params) {
    const trimmed = value.trim();
    if (!trimmed) continue;
    if (isSensitiveUrlParamKey(key) && isSensitiveUrlParamValue(key, trimmed)) {
      return true;
    }
    if (
      CREDENTIAL_CONTEXT_KEY.test(key) &&
      trimmed.length >= 16 &&
      shannonEntropy(trimmed) >= 3.5
    ) {
      return true;
    }
    if (isHighEntropyToken(trimmed)) {
      return true;
    }
    if (depth === 0 && /^https?:\/\//i.test(trimmed) && hasSensitiveUrl(trimmed, 1)) {
      return true;
    }
  }
  return false;
}

function hasSensitiveUrl(text: string, depth = 0): boolean {
  if (!text.includes('://')) return false;
  const matches = text.match(URL_CANDIDATE);
  if (!matches) return false;
  for (const rawCandidate of matches) {
    const candidate = rawCandidate.replace(/[,;.:]+$/, '');
    let parsed: URL;
    try {
      parsed = new URL(candidate);
    } catch {
      continue;
    }
    if (parsed.username || parsed.password) return true;
    if (parsed.search && hasSensitiveSearchParams(parsed.searchParams, depth)) {
      return true;
    }
    const rawHash = parsed.hash.startsWith('#') ? parsed.hash.slice(1) : parsed.hash;
    if (!rawHash) continue;
    const queryIndex = rawHash.indexOf('?');
    if (
      queryIndex >= 0 &&
      hasSensitiveSearchParams(new URLSearchParams(rawHash.slice(queryIndex + 1)), depth)
    ) {
      return true;
    }
    if (rawHash.includes('=')) {
      const fragmentPart = queryIndex >= 0 ? rawHash.slice(0, queryIndex) : rawHash;
      if (hasSensitiveSearchParams(new URLSearchParams(fragmentPart), depth)) {
        return true;
      }
    } else if (isHighEntropyToken(rawHash)) {
      return true;
    }
  }
  return false;
}

export function clipboardFingerprint(text: string): string {
  let h1 = 0x811c9dc5;
  let h2 = 0x9e3779b1;
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    h1 ^= c;
    h1 = Math.imul(h1, 0x01000193);
    h2 ^= c + i;
    h2 = Math.imul(h2, 0x85ebca6b);
  }
  return `${text.length}:${(h1 >>> 0).toString(16)}:${(h2 >>> 0).toString(16)}`;
}

export function isSensitiveClipboardText(text: string): boolean {
  if (!text || text.length > MAX_CLIPBOARD_INTENT_BYTES) return true;
  if (utf8ByteLength(text) > MAX_CLIPBOARD_INTENT_BYTES) return true;
  if (CONTROL_CHARS.test(text)) return true;
  if (SENSITIVE_TEXT_PATTERNS.some((pattern) => pattern.test(text))) return true;
  if (hasSensitiveUrl(text)) return true;
  return hasHighEntropyCredential(text);
}

function isSensitiveJsonKey(key: string): boolean {
  const underscored = normalizeKey(key);
  if (!underscored) return false;
  if (SENSITIVE_JSON_EXACT_KEYS.has(underscored)) return true;
  if (SENSITIVE_JSON_KEY_PATTERN.test(underscored)) return true;
  return SENSITIVE_JSON_KEY_PATTERN.test(underscored.replace(/_/g, ''));
}

function hasNonEmptySensitiveJsonValue(entry: unknown): boolean {
  if (typeof entry === 'string') return entry.trim().length > 0;
  if (typeof entry === 'number') return Number.isFinite(entry);
  if (Array.isArray(entry)) return entry.length > 0;
  if (entry !== null && typeof entry === 'object') return Object.keys(entry).length > 0;
  return false;
}

function hasSensitiveJsonField(
  value: unknown,
  depth = 0,
  budget: { visited: number } = { visited: 0 },
): boolean {
  if (depth > MAX_JSON_DEPTH) return true;
  budget.visited += 1;
  if (budget.visited > MAX_JSON_NODES) return true;
  if (value === null || typeof value !== 'object') return false;
  if (Array.isArray(value)) {
    for (const item of value) {
      if (hasSensitiveJsonField(item, depth + 1, budget)) return true;
    }
    return false;
  }
  for (const [key, entry] of Object.entries(value)) {
    if (isSensitiveJsonKey(key) && hasNonEmptySensitiveJsonValue(entry)) {
      return true;
    }
    if (hasSensitiveJsonField(entry, depth + 1, budget)) return true;
  }
  return false;
}

function pad2(value: number): string {
  return String(value).padStart(2, '0');
}

export function formatLocalTimestamp(epochMs: number): string {
  const date = new Date(epochMs);
  const year = date.getFullYear();
  const month = pad2(date.getMonth() + 1);
  const day = pad2(date.getDate());
  const hour = pad2(date.getHours());
  const minute = pad2(date.getMinutes());
  const second = pad2(date.getSeconds());
  const offsetMinutes = -date.getTimezoneOffset();
  const sign = offsetMinutes >= 0 ? '+' : '-';
  const absOffset = Math.abs(offsetMinutes);
  const offsetHours = pad2(Math.floor(absOffset / 60));
  const offsetMins = pad2(absOffset % 60);
  return `${year}-${month}-${day} ${hour}:${minute}:${second} (UTC${sign}${offsetHours}:${offsetMins})`;
}

function truncateText(value: string, max: number): string {
  if (value.length <= max) return value;
  let end = Math.max(0, max - 1);
  if (end > 0) {
    const last = value.charCodeAt(end - 1);
    if (last >= 0xd800 && last <= 0xdbff) {
      end -= 1;
    }
  }
  return `${value.slice(0, end)}…`;
}

function detectUrl(trimmed: string, fingerprint: string): ClipboardIntent | null {
  if (!/^https?:\/\/\S+$/i.test(trimmed)) return null;
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return null;
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null;
  if (parsed.username || parsed.password) return null;
  const host = parsed.hostname;
  const validHost =
    host === 'localhost' || host.includes('.') || (host.startsWith('[') && host.endsWith(']'));
  if (!validHost) return null;
  const pathname = parsed.pathname === '/' ? '' : parsed.pathname;
  const queryHint = parsed.search ? '?…' : '';
  const path = `${pathname}${queryHint}`;
  return {
    kind: 'url',
    fingerprint,
    url: parsed.href,
    displayHost: parsed.host,
    displayPath: truncateText(path, 72),
  };
}

function detectTimestamp(trimmed: string, fingerprint: string): ClipboardIntent | null {
  if (!/^\d{10}$|^\d{13}$/.test(trimmed)) return null;
  const numeric = Number(trimmed);
  if (!Number.isSafeInteger(numeric)) return null;
  if (trimmed.length === 10) {
    if (numeric < MIN_TIMESTAMP_SECONDS || numeric > MAX_TIMESTAMP_SECONDS) return null;
    const epochMs = numeric * 1000;
    return {
      kind: 'timestamp',
      fingerprint,
      raw: trimmed,
      unit: 'seconds',
      epochMs,
      iso: new Date(epochMs).toISOString(),
      local: formatLocalTimestamp(epochMs),
    };
  }
  if (numeric < MIN_TIMESTAMP_MS || numeric > MAX_TIMESTAMP_MS) return null;
  return {
    kind: 'timestamp',
    fingerprint,
    raw: trimmed,
    unit: 'milliseconds',
    epochMs: numeric,
    iso: new Date(numeric).toISOString(),
    local: formatLocalTimestamp(numeric),
  };
}

type JsonDetection =
  | { readonly status: 'not_json' }
  | { readonly status: 'rejected' }
  | { readonly status: 'matched'; readonly intent: ClipboardIntent };

function detectJson(trimmed: string, fingerprint: string): JsonDetection {
  const first = trimmed[0];
  const last = trimmed[trimmed.length - 1];
  if (!((first === '{' && last === '}') || (first === '[' && last === ']'))) {
    return { status: 'not_json' };
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch (err) {
    if (err instanceof RangeError) return { status: 'rejected' };
    return { status: 'not_json' };
  }
  if (parsed === null || typeof parsed !== 'object') return { status: 'not_json' };
  if (hasSensitiveJsonField(parsed)) return { status: 'rejected' };
  const formatted = JSON.stringify(parsed, null, 2);
  const minified = JSON.stringify(parsed);
  return {
    status: 'matched',
    intent: {
      kind: 'json',
      fingerprint,
      formatted,
      minified,
      rootType: Array.isArray(parsed) ? 'array' : 'object',
      entryCount: Array.isArray(parsed) ? parsed.length : Object.keys(parsed).length,
    },
  };
}

const PYTHON_TRACEBACK = /Traceback \(most recent call last\):/;
const RUST_PANIC = /(?:thread '[^']+' panicked at |^panicked at )/m;
const RUST_COMPILER_ERROR = /^error\[E\d{4}\]:[ \t]+\S/m;
const GO_PANIC = /^panic:[ \t]+\S/m;
const GO_RUNTIME_PANIC =
  /^panic:[ \t]+(?:runtime error:|interface conversion:|send on closed channel|deadlock)/m;
const GO_GOROUTINE = /goroutine \d+ \[/i;
const GO_STACK_FRAME = /^[ \t]+[^\s]+\.go:\d+(?:[ \t]+\+0x[0-9a-f]+)?(?=\s|$)/m;
const GO_STACK_OFFSET_FRAME = /^[ \t]+[^\s]+\.go:\d+[ \t]+\+0x[0-9a-f]+/m;
const STACK_FRAME =
  /^[ \t]+(?:at[ \t]+(?:[^\n]+\([^()\n]+:\d+(?::\d+)?\)|(?:file:\/\/|https?:\/\/|\/|[A-Za-z]:\\)[^\s\n]+:\d+(?::\d+)?|[^\s()\n]+\.[A-Za-z0-9]{1,8}:\d+(?::\d+)?)|File "[^"]+", line \d+|-->[ \t]+[^\s]+:\d+:\d+)/m;
const TYPED_ERROR_LINE =
  /^[ \t]*(?:[A-Z][A-Za-z0-9_$.]*(?:Error|Exception|Panic)|ERR_[A-Z0-9_]+):[ \t]+\S/m;
const GENERIC_ERROR_HEADLINE = /^[ \t]*(?:Error|Fatal|Exception|Caused by):[ \t]+\S/m;
const ERROR_SIGNAL =
  /(?:\b(?:ERR_[A-Z0-9_]+|E(?:NOENT|ACCES|CONNREFUSED|ADDRINUSE|TIMEDOUT|PIPE|PERM|EXIST|ISDIR|NOTDIR)|errno|exit code \d+|Caused by:)\b|(?:^|[\s(['"])[^\s()\n'"]+\.[A-Za-z0-9]{1,8}:\d+(?::\d+)?)/;

function extractErrorSummary(trimmed: string): string {
  const lines = trimmed
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  if (PYTHON_TRACEBACK.test(trimmed)) {
    for (let i = lines.length - 1; i >= 0; i--) {
      if (TYPED_ERROR_LINE.test(lines[i]!)) return truncateLine(lines[i]!);
    }
  }
  for (const line of lines) {
    if (
      TYPED_ERROR_LINE.test(line) ||
      RUST_COMPILER_ERROR.test(line) ||
      RUST_PANIC.test(line) ||
      GO_PANIC.test(line) ||
      GENERIC_ERROR_HEADLINE.test(line)
    ) {
      return truncateLine(line);
    }
  }
  return truncateLine(lines[0] ?? '');
}

function truncateLine(line: string, max = 96): string {
  return truncateText(line.replace(/\s+/g, ' ').trim(), max);
}

function detectError(trimmed: string, fingerprint: string): ClipboardIntent | null {
  const hasTraceback = PYTHON_TRACEBACK.test(trimmed);
  const hasRust = RUST_PANIC.test(trimmed) || RUST_COMPILER_ERROR.test(trimmed);
  const hasGoFrame = GO_STACK_FRAME.test(trimmed);
  const hasGoGoroutine = GO_GOROUTINE.test(trimmed);
  const hasStackFrame = STACK_FRAME.test(trimmed);
  const hasGoPanic =
    GO_RUNTIME_PANIC.test(trimmed) ||
    (GO_PANIC.test(trimmed) && (hasStackFrame || hasGoFrame || hasGoGoroutine));
  const hasGoStack = GO_STACK_OFFSET_FRAME.test(trimmed) || (hasGoGoroutine && hasGoFrame);
  const hasTypedError = TYPED_ERROR_LINE.test(trimmed);
  const hasGenericError =
    GENERIC_ERROR_HEADLINE.test(trimmed) &&
    (hasStackFrame || hasGoFrame || ERROR_SIGNAL.test(trimmed));

  if (
    !hasTraceback &&
    !hasRust &&
    !hasGoPanic &&
    !hasGoStack &&
    !hasTypedError &&
    !hasGenericError &&
    !hasStackFrame
  ) {
    return null;
  }
  const summary = extractErrorSummary(trimmed);
  if (!summary) return null;
  return {
    kind: 'error',
    fingerprint,
    text: trimmed,
    summary,
  };
}

export function detectClipboardIntent(raw: string | null | undefined): ClipboardIntent | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (isSensitiveClipboardText(trimmed)) return null;
  const fingerprint = clipboardFingerprint(trimmed);
  const url = detectUrl(trimmed, fingerprint);
  if (url) return url;
  const timestamp = detectTimestamp(trimmed, fingerprint);
  if (timestamp) return timestamp;
  const json = detectJson(trimmed, fingerprint);
  if (json.status === 'matched') return json.intent;
  if (json.status === 'rejected') return null;
  return detectError(trimmed, fingerprint);
}

export interface QuickContextHost {
  frontmostApplication(): Promise<string | null | undefined>;
  clipboardTextChange(
    seen: number | null,
  ): Promise<{ change: number; text?: string | null | undefined }>;
}

export interface QuickContextSessionOptions {
  host: QuickContextHost;
  setApp(app: string | null): void;
  setIntent(intent: ClipboardIntent | null): void;
  setOpenAt(at: number): void;
  isEnabled(): boolean;
  isOpened(): boolean;
  batch?(run: () => void): void;
  frontmostTimeoutMs?: number;
  clipboardGraceMs?: number;
  now?: () => number;
}

function raceWithTimeout<T>(
  promise: Promise<T>,
  timeoutMs: number,
): Promise<{ timedOut: true } | { timedOut: false; value: T }> {
  if (timeoutMs <= 0) {
    return promise.then((value) => ({ timedOut: false as const, value }));
  }
  return new Promise((resolve, reject) => {
    let settled = false;
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      resolve({ timedOut: true as const });
    }, timeoutMs);
    promise.then(
      (value) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        resolve({ timedOut: false as const, value });
      },
      (reason) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        reject(reason);
      },
    );
  });
}

export function createQuickContextSession(options: QuickContextSessionOptions) {
  const frontmostTimeoutMs = options.frontmostTimeoutMs ?? 120;
  const clipboardGraceMs = options.clipboardGraceMs ?? 40;
  const now = options.now ?? Date.now;
  let ticket = 0;
  let pendingOpenTicket: number | null = null;
  let committedTicket: number | null = null;

  const captureFrontmost = async (): Promise<string | null> => {
    try {
      const outcome = await raceWithTimeout(
        options.host.frontmostApplication(),
        frontmostTimeoutMs,
      );
      if (outcome.timedOut) return null;
      return typeof outcome.value === 'string' && outcome.value.trim().length > 0
        ? outcome.value
        : null;
    } catch {
      return null;
    }
  };

  const readClipboard = (activeTicket: number): Promise<ClipboardIntent | null> =>
    options.host.clipboardTextChange(null).then(
      ({ text }) => (activeTicket === ticket && text ? detectClipboardIntent(text) : null),
      () => null,
    );

  const reset = () => {
    ticket += 1;
    pendingOpenTicket = null;
    committedTicket = null;
    const clear = () => {
      options.setApp(null);
      options.setIntent(null);
    };
    if (options.batch) options.batch(clear);
    else clear();
  };

  const openBeforeFocus = async (
    commit: () => void,
    preCapturedApp?: string | null,
  ): Promise<boolean> => {
    const current = ++ticket;
    pendingOpenTicket = current;
    const app = preCapturedApp !== undefined ? preCapturedApp : await captureFrontmost();
    if (current !== ticket || !options.isEnabled()) {
      if (pendingOpenTicket === current) pendingOpenTicket = null;
      return false;
    }

    let initialIntent: ClipboardIntent | null = null;
    let deferredClipboard: Promise<ClipboardIntent | null> | null = null;
    if (canReadClipboardForApp(app)) {
      const clipboardRead = readClipboard(current);
      const outcome = await raceWithTimeout(clipboardRead, clipboardGraceMs);
      if (current !== ticket || !options.isEnabled()) {
        if (pendingOpenTicket === current) pendingOpenTicket = null;
        return false;
      }
      if (outcome.timedOut) {
        deferredClipboard = clipboardRead;
      } else {
        initialIntent = outcome.value;
      }
    }

    pendingOpenTicket = null;
    committedTicket = current;
    const apply = () => {
      options.setOpenAt(now());
      options.setApp(app);
      options.setIntent(initialIntent);
      commit();
    };
    if (options.batch) options.batch(apply);
    else apply();

    if (deferredClipboard !== null) {
      void deferredClipboard.then((intent) => {
        if (current === ticket && options.isEnabled() && options.isOpened()) {
          options.setIntent(intent);
        }
      });
    }
    return true;
  };

  const sync = (opened: boolean, enabled: boolean) => {
    if (!enabled || !opened) {
      reset();
      return;
    }
    if (committedTicket === ticket) return;
    const current = ++ticket;
    committedTicket = current;
    options.setOpenAt(now());
    void captureFrontmost().then((app) => {
      if (current !== ticket || !options.isEnabled() || !options.isOpened()) return;
      options.setApp(app);
      if (!canReadClipboardForApp(app)) {
        options.setIntent(null);
        return;
      }
      void readClipboard(current).then((intent) => {
        if (current === ticket && options.isEnabled() && options.isOpened()) {
          options.setIntent(intent);
        }
      });
    });
  };

  return {
    captureFrontmost,
    openBeforeFocus,
    sync,
    reset,
    isPendingOpen: () => pendingOpenTicket !== null,
  };
}

export function findBarFallback<
  Tool,
  Handle extends { fallbacks?(query: string): readonly QuickFallback[] },
>(
  attached: readonly { tool: Tool; handle: Handle }[],
  query: string,
): { tool: Tool; fallback: QuickFallback } | null {
  let firstBar: { tool: Tool; fallback: QuickFallback } | null = null;
  for (const { tool, handle } of attached) {
    for (const fallback of handle.fallbacks?.(query) ?? []) {
      if ((fallback.placement ?? 'bar') !== 'bar') continue;
      if (fallback.shortcut === 'mod+enter') return { tool, fallback };
      if (firstBar === null) firstBar = { tool, fallback };
    }
  }
  return firstBar;
}
