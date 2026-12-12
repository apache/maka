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

export type SafeRemoteImage = {
  readonly url: string;
  readonly filename: string;
  readonly hostname: string;
};

const SAFE_RASTER_EXT_RE = /^.+\.(?:png|jpe?g|gif|webp)$/i;
const IPV4_RE = /^(\d+)\.(\d+)\.(\d+)\.(\d+)$/;
const VALID_TLD_RE = /^(?:[a-z]{2,}|xn--[a-z0-9-]{2,})$/;
const INTERNAL_SUFFIXES = [
  '.localhost',
  '.local',
  '.internal',
  '.localdomain',
  '.home.arpa',
  '.lan',
  '.home',
  '.corp',
  '.intranet',
  '.arpa',
];

function hasControlChar(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return true;
  }
  return false;
}

function hasControlOrWhitespace(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    if (code <= 0x20 || (code >= 0x7f && code <= 0x9f)) return true;
  }
  return false;
}

function isDisallowedIpv4(host: string): boolean {
  const match = IPV4_RE.exec(host);
  if (!match) return false;
  const a = Number(match[1]);
  const b = Number(match[2]);
  const c = Number(match[3]);
  const d = Number(match[4]);
  if (
    !Number.isInteger(a) ||
    !Number.isInteger(b) ||
    !Number.isInteger(c) ||
    !Number.isInteger(d) ||
    a < 0 ||
    a > 255 ||
    b < 0 ||
    b > 255 ||
    c < 0 ||
    c > 255 ||
    d < 0 ||
    d > 255
  ) {
    return true;
  }
  if (a === 0 || a === 10 || a === 127 || a >= 224) return true;
  if (a === 100 && b >= 64 && b <= 127) return true;
  if (a === 169 && b === 254) return true;
  if (a === 172 && b >= 16 && b <= 31) return true;
  if (a === 192 && b === 0 && (c === 0 || c === 2)) return true;
  if (a === 192 && b === 88 && c === 99) return true;
  if (a === 192 && b === 168) return true;
  if (a === 198 && (b === 18 || b === 19)) return true;
  if (a === 198 && b === 51 && c === 100) return true;
  if (a === 203 && b === 0 && c === 113) return true;
  return false;
}

function isSafePublicHost(hostname: string): boolean {
  const host = hostname.toLowerCase();
  if (!host || host.endsWith('.')) return false;
  if (host.startsWith('[') || host.includes(':')) return false;
  if (host === 'localhost') return false;
  if (INTERNAL_SUFFIXES.some((suffix) => host.endsWith(suffix))) return false;
  if (IPV4_RE.test(host)) return !isDisallowedIpv4(host);
  const labels = host.split('.');
  if (labels.length < 2) return false;
  if (labels.some((label) => label.length === 0)) return false;
  const tld = labels[labels.length - 1]!;
  return VALID_TLD_RE.test(tld);
}

function decodeDisplayFilename(segment: string): string {
  try {
    const decoded = decodeURIComponent(segment).trim();
    if (!decoded || hasControlChar(decoded)) return segment;
    return decoded;
  } catch {
    return segment;
  }
}

/**
 * Admit only strict public HTTPS raster image URLs (.png/.jpg/.jpeg/.gif/.webp)
 * for side-pane Stage preview. Rejects HTTP, SVG, credentials, backslashes,
 * localhost, internal domains, IPv6 literals, and private/reserved IPv4 ranges.
 */
export function parseSafeRemoteImageUrl(raw: string): SafeRemoteImage | null {
  if (!raw || hasControlOrWhitespace(raw) || raw.includes('\\')) return null;
  if (!/^https:\/\//i.test(raw)) return null;

  const afterScheme = raw.slice('https://'.length);
  const authorityEnd = afterScheme.search(/[/?#]/);
  const rawAuthority = authorityEnd >= 0 ? afterScheme.slice(0, authorityEnd) : afterScheme;
  if (!rawAuthority || rawAuthority.includes('@')) return null;

  let parsed: URL;
  try {
    parsed = new URL(raw);
  } catch {
    return null;
  }
  if (parsed.protocol !== 'https:') return null;
  if (parsed.port !== '' && parsed.port !== '443') return null;
  if (parsed.username !== '' || parsed.password !== '') return null;
  if (!isSafePublicHost(parsed.hostname)) return null;

  const lastSlash = parsed.pathname.lastIndexOf('/');
  const leaf = lastSlash >= 0 ? parsed.pathname.slice(lastSlash + 1) : parsed.pathname;
  if (!leaf || leaf.startsWith('.') || !SAFE_RASTER_EXT_RE.test(leaf)) return null;

  return {
    url: parsed.href,
    filename: decodeDisplayFilename(leaf),
    hostname: parsed.hostname.toLowerCase(),
  };
}
