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

export const MAX_BROWSER_URL_LENGTH = 4096;

export type UrlRejectReason =
  | 'empty'
  | 'too_long'
  | 'control_chars'
  | 'whitespace'
  | 'unsupported_scheme'
  | 'credentials_disallowed'
  | 'invalid_host'
  | 'invalid_url';

export type UrlValidationResult =
  | {
      readonly ok: true;
      readonly url: string;
      readonly origin: string;
      readonly host: string;
      readonly hostname: string;
      readonly protocol: 'http:' | 'https:';
      readonly isSecure: boolean;
      readonly isLocalhost: boolean;
    }
  | {
      readonly ok: false;
      readonly reason: UrlRejectReason;
    };

const EXPLICIT_SCHEME_RE = /^[a-zA-Z][a-zA-Z0-9+.-]*:/;
const BARE_HOST_PORT_RE = /^(?:localhost|[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)+):\d{1,5}(?:[/?#]|$)/i;
// biome-ignore lint/suspicious/noControlCharactersInRegex: intentional check to block ASCII control characters in URLs
const CONTROL_CHAR_RE = /[\u0000-\u001F\u007F]/;
const WHITESPACE_RE = /\s/;
const LOOPBACK_IPV4_RE = /^127\.(?:\d{1,3}\.){2}\d{1,3}$/;

/** Check whether a parsed hostname refers to a local loopback/development host. */
export function isLocalhostHostname(hostname: string): boolean {
  const lower = hostname.toLowerCase();
  return (
    lower === 'localhost' ||
    lower.endsWith('.localhost') ||
    lower === '0.0.0.0' ||
    lower === '[::1]' ||
    lower === '::1' ||
    LOOPBACK_IPV4_RE.test(lower)
  );
}

function isBareHostCandidateLocal(candidate: string): boolean {
  const hostPort = candidate.split(/[/?#]/, 1)[0] ?? '';
  if (!hostPort) return false;
  const lower = hostPort.toLowerCase();
  if (lower === 'localhost' || lower.startsWith('localhost:')) return true;
  if (lower.startsWith('[::1]') || lower === '::1') return true;
  const bareHost = lower.split(':', 1)[0] ?? '';
  return (
    bareHost === '0.0.0.0' || bareHost.endsWith('.localhost') || LOOPBACK_IPV4_RE.test(bareHost)
  );
}

function hasValidHostname(hostname: string): boolean {
  if (!hostname || hostname.length > 253) return false;
  if (hostname.startsWith('.') || hostname.endsWith('.') || hostname.includes('..')) return false;
  if (WHITESPACE_RE.test(hostname) || CONTROL_CHAR_RE.test(hostname)) return false;
  // Bracketed IPv6 literal (validated by URL parser)
  if (hostname.startsWith('[') && hostname.endsWith(']')) {
    return hostname.length > 2;
  }
  // Localhost or dotted hostname / IPv4
  if (isLocalhostHostname(hostname)) return true;
  if (!hostname.includes('.')) return false;
  return /^[a-zA-Z0-9.-]+$/.test(hostname);
}

function validateParsedHttpUrl(candidate: string): UrlValidationResult {
  let parsed: URL;
  try {
    parsed = new URL(candidate);
  } catch {
    return { ok: false, reason: 'invalid_url' };
  }

  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    return { ok: false, reason: 'unsupported_scheme' };
  }

  if (parsed.username || parsed.password) {
    return { ok: false, reason: 'credentials_disallowed' };
  }

  if (!hasValidHostname(parsed.hostname)) {
    return { ok: false, reason: 'invalid_host' };
  }

  const normalized = parsed.toString();
  if (normalized.length > MAX_BROWSER_URL_LENGTH) {
    return { ok: false, reason: 'too_long' };
  }

  return {
    ok: true,
    url: normalized,
    origin: parsed.origin,
    host: parsed.host,
    hostname: parsed.hostname,
    protocol: parsed.protocol,
    isSecure: parsed.protocol === 'https:',
    isLocalhost: isLocalhostHostname(parsed.hostname),
  };
}

/**
 * Validate and normalize user input from the browser address bar.
 *
 * Security invariants:
 * - Only `http:` and `https:` URLs are accepted.
 * - Any explicit non-http(s) scheme (`javascript:`, `data:`, `vbscript:`, `file:`, `blob:`, etc.)
 *   is rejected rather than prefixed with `https://`.
 * - Control characters, embedded whitespace, protocol-relative `//` prefixes, backslash authority
 *   tricks, and embedded credentials (`user:pass@host`) are rejected.
 * - Bare hosts without a scheme default to `http://` for localhost/loopback and `https://` otherwise.
 */
export function normalizeAddressBarUrl(raw: string): UrlValidationResult {
  if (typeof raw !== 'string') return { ok: false, reason: 'invalid_url' };
  if (CONTROL_CHAR_RE.test(raw)) return { ok: false, reason: 'control_chars' };

  const trimmed = raw.trim();
  if (!trimmed) return { ok: false, reason: 'empty' };
  if (trimmed.length > MAX_BROWSER_URL_LENGTH) return { ok: false, reason: 'too_long' };
  if (WHITESPACE_RE.test(trimmed)) return { ok: false, reason: 'whitespace' };

  // Block protocol-relative URLs and backslash authority obfuscation.
  if (trimmed.startsWith('//') || trimmed.startsWith('\\')) {
    return { ok: false, reason: 'invalid_url' };
  }

  const firstSlash = trimmed.search(/[/?#]/);
  const authorityPrefix = firstSlash === -1 ? trimmed : trimmed.slice(0, firstSlash);

  if (EXPLICIT_SCHEME_RE.test(trimmed) && !BARE_HOST_PORT_RE.test(trimmed)) {
    const scheme = trimmed.slice(0, trimmed.indexOf(':') + 1).toLowerCase();
    if (scheme !== 'http:' && scheme !== 'https:') {
      // Distinguish bare "user:pass@host" credentials from true URL schemes like "mailto:a@b".
      if (authorityPrefix.includes('@') && scheme !== 'mailto:') {
        return { ok: false, reason: 'credentials_disallowed' };
      }
      return { ok: false, reason: 'unsupported_scheme' };
    }
    // Reject scheme followed by backslashes or missing "//" (e.g. "http:example.com", "https:\\evil.com")
    const afterScheme = trimmed.slice(scheme.length);
    if (
      !afterScheme.startsWith('//') ||
      afterScheme.startsWith('///') ||
      afterScheme.includes('\\')
    ) {
      return { ok: false, reason: 'invalid_url' };
    }
    return validateParsedHttpUrl(trimmed);
  }

  // Reject colon-prefixed garbage or bare backslashes before host inference.
  if (trimmed.startsWith(':') || trimmed.includes('\\')) {
    return { ok: false, reason: 'invalid_url' };
  }

  if (authorityPrefix.includes('@')) {
    return { ok: false, reason: 'credentials_disallowed' };
  }

  const defaultScheme = isBareHostCandidateLocal(trimmed) ? 'http://' : 'https://';
  return validateParsedHttpUrl(`${defaultScheme}${trimmed}`);
}

/**
 * Strictly validate an explicit `http://` or `https://` URL supplied by an Agent tool call
 * or reported by a native WebView navigation event. Never auto-prefixes missing schemes.
 */
export function validateStrictHttpUrl(raw: string): UrlValidationResult {
  if (typeof raw !== 'string') return { ok: false, reason: 'invalid_url' };
  if (CONTROL_CHAR_RE.test(raw)) return { ok: false, reason: 'control_chars' };

  const trimmed = raw.trim();
  if (!trimmed) return { ok: false, reason: 'empty' };
  if (trimmed.length > MAX_BROWSER_URL_LENGTH) return { ok: false, reason: 'too_long' };
  if (WHITESPACE_RE.test(trimmed)) return { ok: false, reason: 'whitespace' };

  if (!EXPLICIT_SCHEME_RE.test(trimmed)) {
    return { ok: false, reason: 'unsupported_scheme' };
  }
  const scheme = trimmed.slice(0, trimmed.indexOf(':') + 1).toLowerCase();
  if (scheme !== 'http:' && scheme !== 'https:') {
    return { ok: false, reason: 'unsupported_scheme' };
  }
  const afterScheme = trimmed.slice(scheme.length);
  if (
    !afterScheme.startsWith('//') ||
    afterScheme.startsWith('///') ||
    afterScheme.includes('\\')
  ) {
    return { ok: false, reason: 'invalid_url' };
  }

  return validateParsedHttpUrl(trimmed);
}

/** Derive a concise human-readable host label from a validated URL. */
export function formatHostLabel(url: string): string {
  try {
    const parsed = new URL(url);
    return parsed.host.replace(/^www\./, '');
  } catch {
    return url;
  }
}

/** Derive a compact tab title from page title or URL fallback. */
export function deriveTabTitle(
  url: string | null,
  pageTitle?: string | null,
  emptyLabel = 'New Tab',
): string {
  const cleanTitle = typeof pageTitle === 'string' ? pageTitle.trim() : '';
  if (cleanTitle) return cleanTitle;
  if (!url) return emptyLabel;
  return formatHostLabel(url);
}
