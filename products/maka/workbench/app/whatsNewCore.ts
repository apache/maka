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

export const MAX_RELEASE_NOTES_CHARS = 32 * 1024;

export const WHATS_NEW_SETTINGS_ROUTES = [
  'general',
  'connections',
  'roles',
  'skills',
  'mcp',
  'web-search',
  'channels',
  'network',
  'storage',
  'system-permissions',
  'remote-access',
  'plugins',
] as const;

export type WhatsNewSettingsRoute = (typeof WHATS_NEW_SETTINGS_ROUTES)[number];

const SETTINGS_ROUTE_SET = new Set<string>(WHATS_NEW_SETTINGS_ROUTES);

export type WhatsNewRouteOptions = {
  allowSystemPermissions?: boolean;
};

export type ActionableSettingsLink = {
  route: WhatsNewSettingsRoute;
  labelKey:
    | 'General'
    | 'Models'
    | 'Roles'
    | 'Skills'
    | 'MCP servers'
    | 'Web search'
    | 'Channels'
    | 'Network'
    | 'Storage'
    | 'System permissions'
    | 'Remote Access'
    | 'Plugins';
};

const ROUTE_LABEL_KEYS: Record<WhatsNewSettingsRoute, ActionableSettingsLink['labelKey']> = {
  general: 'General',
  connections: 'Models',
  roles: 'Roles',
  skills: 'Skills',
  mcp: 'MCP servers',
  'web-search': 'Web search',
  channels: 'Channels',
  network: 'Network',
  storage: 'Storage',
  'system-permissions': 'System permissions',
  'remote-access': 'Remote Access',
  plugins: 'Plugins',
};

const KEYWORD_ROUTES: readonly { route: WhatsNewSettingsRoute; pattern: RegExp }[] = [
  { route: 'channels', pattern: /\b(channels?|discord|telegram|feishu|lark|slack|ilink)\b/i },
  { route: 'plugins', pattern: /\b(quick\s*tools?|plugins?|marketplace|artifacts?)\b/i },
  {
    route: 'connections',
    pattern: /\b(models?|providers?|connections?|external\s+agents?|acp)\b/i,
  },
  { route: 'mcp', pattern: /\bmcp(\s+servers?)?\b/i },
  { route: 'skills', pattern: /\bskills?\b/i },
  { route: 'remote-access', pattern: /\b(remote\s+access|maka\s+server|relay|fleet)\b/i },
  { route: 'web-search', pattern: /\bweb\s+search\b/i },
  { route: 'storage', pattern: /\b(storage|archive|lifecycle\s+sweep)\b/i },
  { route: 'roles', pattern: /\b(agent\s+roles?|roles?)\b/i },
  { route: 'network', pattern: /\bproxy\b/i },
  {
    route: 'general',
    pattern: /\b(predictions?|theme|appearance|dictation|prompt\s+templates?|updates?)\b/i,
  },
];

const IPV4_RE = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/;

function isNonPublicIpv4Octets(a: number, b: number, c: number, d: number): boolean {
  if (a > 255 || b > 255 || c > 255 || d > 255) return true;
  if (a === 0 || a === 10 || a === 127) return true;
  if (a === 100 && (b & 0xc0) === 64) return true;
  if (a === 169 && b === 254) return true;
  if (a === 172 && b >= 16 && b <= 31) return true;
  if (a === 192 && b === 168) return true;
  if (a === 192 && b === 0 && c === 2) return true;
  if (a === 198 && b === 51 && c === 100) return true;
  if (a === 203 && b === 0 && c === 113) return true;
  if (a >= 224) return true;
  return false;
}

function isNonPublicIpv6(rawHost: string): boolean {
  const addr = rawHost.toLowerCase();
  if (addr === '::' || addr === '::1') return true;
  if (addr.startsWith('::ffff:')) {
    const tail = addr.slice('::ffff:'.length);
    const ipv4 = IPV4_RE.exec(tail);
    if (ipv4) {
      return isNonPublicIpv4Octets(
        Number(ipv4[1]),
        Number(ipv4[2]),
        Number(ipv4[3]),
        Number(ipv4[4]),
      );
    }
    const hexParts = tail.split(':');
    if (hexParts.length === 2) {
      const hi = Number.parseInt(hexParts[0]!, 16);
      const lo = Number.parseInt(hexParts[1]!, 16);
      if (Number.isFinite(hi) && Number.isFinite(lo)) {
        return isNonPublicIpv4Octets((hi >> 8) & 0xff, hi & 0xff, (lo >> 8) & 0xff, lo & 0xff);
      }
    }
    return true;
  }
  const firstChunk = addr.split(':')[0] ?? '';
  const firstWord = Number.parseInt(firstChunk || '0', 16);
  if (!Number.isFinite(firstWord)) return true;
  if ((firstWord & 0xfe00) === 0xfc00) return true;
  if ((firstWord & 0xffc0) === 0xfe80) return true;
  if ((firstWord & 0xff00) === 0xff00) return true;
  return false;
}

function isPublicHostname(hostname: string): boolean {
  if (!hostname) return false;
  if (hostname.startsWith('[') && hostname.endsWith(']')) {
    return !isNonPublicIpv6(hostname.slice(1, -1));
  }
  if (hostname.includes(':')) {
    return !isNonPublicIpv6(hostname);
  }
  const ipv4 = IPV4_RE.exec(hostname);
  if (ipv4) {
    return !isNonPublicIpv4Octets(
      Number(ipv4[1]),
      Number(ipv4[2]),
      Number(ipv4[3]),
      Number(ipv4[4]),
    );
  }
  const domain = hostname.replace(/\.+$/, '').toLowerCase();
  if (!domain) return false;
  if (
    domain === 'localhost' ||
    domain.endsWith('.localhost') ||
    domain.endsWith('.local') ||
    domain.endsWith('.internal')
  ) {
    return false;
  }
  return true;
}

export function sanitizeWhatsNewExternalUrl(raw: string | null | undefined): string | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length !== raw.length || trimmed.includes('\\')) return null;
  for (let i = 0; i < trimmed.length; i++) {
    const code = trimmed.charCodeAt(i);
    if (code <= 0x20 || code === 0x7f) return null;
  }
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== 'https:') return null;
    if (!parsed.hostname || parsed.username || parsed.password) return null;
    if (!isPublicHostname(parsed.hostname)) return null;
    return parsed.toString();
  } catch {
    return null;
  }
}

export function isAllowedSettingsRoute(
  route: string,
  options?: WhatsNewRouteOptions,
): route is WhatsNewSettingsRoute {
  if (!SETTINGS_ROUTE_SET.has(route)) return false;
  if (route === 'system-permissions' && options?.allowSystemPermissions !== true) return false;
  return true;
}

export function parseSafeInternalSettingsRoute(
  raw: string | null | undefined,
  options?: WhatsNewRouteOptions,
): WhatsNewSettingsRoute | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  const prefix = 'maka-settings://';
  if (!trimmed.startsWith(prefix)) return null;
  const candidate = trimmed.slice(prefix.length);
  if (!candidate || /[/\\?#\s]/.test(candidate)) return null;
  return isAllowedSettingsRoute(candidate, options) ? candidate : null;
}

export function resolveWhatsNewLink(
  raw: string | null | undefined,
  options?: WhatsNewRouteOptions,
): { kind: 'settings'; route: WhatsNewSettingsRoute } | { kind: 'external'; url: string } | null {
  const internal = parseSafeInternalSettingsRoute(raw, options);
  if (internal) return { kind: 'settings', route: internal };
  const external = sanitizeWhatsNewExternalUrl(raw);
  if (external) return { kind: 'external', url: external };
  return null;
}

const INLINE_CODE_RE = /\x60([^\x60]+)\x60/g;
const CODE_FENCE = '\x60\x60\x60';
const REF_DEF_RE = /^\s*\[([^\]]+)\]:\s*(?:<([^>\n]+)>|([^\s]+))(.*)$/;

function formatSafeLink(label: string, target: string, options?: WhatsNewRouteOptions): string {
  const resolved = resolveWhatsNewLink(target, options);
  if (!resolved) return label;
  return resolved.kind === 'external'
    ? '[' + label + '](' + resolved.url + ')'
    : '[' + label + '](maka-settings://' + resolved.route + ')';
}

function sanitizeProseLine(line: string, options?: WhatsNewRouteOptions): string {
  let out = line
    .replace(/!\[([^\]]*)\]\(<[^>\n]*>(?:\s+"[^"]*")?\)/g, (_m, alt: string) => alt.trim())
    .replace(/!\[([^\]]*)\]\([^)\n]*\)/g, (_m, alt: string) => alt.trim())
    .replace(/!\[([^\]]*)\]\[[^\]]*\]/g, (_m, alt: string) => alt.trim());

  out = out.replace(
    /\[([^\]]+)\]\(<([^>\n]+)>(?:\s+"[^"]*")?\)/g,
    (_m, label: string, target: string) => formatSafeLink(label, target, options),
  );
  out = out.replace(
    /\[([^\]]+)\]\(([^)\s]+)(?:\s+"[^"]*")?\)/g,
    (_m, label: string, target: string) => formatSafeLink(label, target, options),
  );

  out = out.replace(/<([a-zA-Z][a-zA-Z0-9+.-]*:[^>\s]+)>/g, (_m, target: string) => {
    const resolved = resolveWhatsNewLink(target, options);
    if (!resolved) return '\x60' + target + '\x60';
    return resolved.kind === 'external'
      ? '<' + resolved.url + '>'
      : '<maka-settings://' + resolved.route + '>';
  });

  const segments = out.split(/(\x60[^\x60]*\x60)/g);
  for (let i = 0; i < segments.length; i += 2) {
    segments[i] = segments[i]!.replace(/(?<![(\[<])\bhttps?:\/\/[^\s<>()\[\]]+/gi, (match) => {
      const trailing = /[.,;:!?]+$/.exec(match)?.[0] ?? '';
      const core = trailing ? match.slice(0, -trailing.length) : match;
      if (sanitizeWhatsNewExternalUrl(core)) return match;
      return '\x60' + core + '\x60' + trailing;
    });
  }
  return segments.join('');
}

export function sanitizeReleaseNotesMarkdown(
  raw: string | null | undefined,
  options?: WhatsNewRouteOptions,
): string {
  if (typeof raw !== 'string') return '';
  let text = raw.replace(/\r\n?/g, '\n').replace(/<!--[\s\S]*?-->/g, '');
  if (text.length > MAX_RELEASE_NOTES_CHARS) {
    text = text.slice(0, MAX_RELEASE_NOTES_CHARS);
  }

  const lines = text.split('\n');
  const kept: string[] = [];
  let inFence = false;
  for (const line of lines) {
    const trimmed = line.trimStart();
    if (trimmed.startsWith(CODE_FENCE) || trimmed.startsWith('~~~')) {
      inFence = !inFence;
      kept.push(line);
      continue;
    }
    if (inFence) {
      kept.push(line);
      continue;
    }
    const refMatch = REF_DEF_RE.exec(line);
    if (refMatch) {
      const label = refMatch[1]!;
      const target = refMatch[2] ?? refMatch[3] ?? '';
      const resolved = resolveWhatsNewLink(target, options);
      if (resolved) {
        const safeTarget =
          resolved.kind === 'external' ? resolved.url : 'maka-settings://' + resolved.route;
        kept.push('[' + label + ']: ' + safeTarget);
      }
      continue;
    }
    kept.push(sanitizeProseLine(line, options));
  }

  return kept
    .join('\n')
    .replace(/\n{3,}/g, '\n\n')
    .trim();
}

function stripInlineMarkdown(line: string): string {
  return line
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/\[([^\]]+)\]\[[^\]]*\]/g, '$1')
    .replace(INLINE_CODE_RE, '$1')
    .replace(/(\*\*|__|\*|_)(.*?)\1/g, '$2')
    .replace(/\s+/g, ' ')
    .trim();
}

export function summarizeReleaseNotes(raw: string | null | undefined, maxItems = 2): string[] {
  const sanitized = sanitizeReleaseNotesMarkdown(raw);
  if (!sanitized || maxItems <= 0) return [];
  const bullets: string[] = [];
  const paragraphs: string[] = [];
  const seen = new Set<string>();
  for (const rawLine of sanitized.split('\n')) {
    const line = rawLine.trim();
    if (
      !line ||
      line.startsWith('#') ||
      line.startsWith(CODE_FENCE) ||
      line === '---' ||
      line === '***' ||
      REF_DEF_RE.test(line)
    ) {
      continue;
    }
    const bulletMatch = /^(?:[-*+]|\d+\.)\s+(.+)$/.exec(line);
    const cleaned = stripInlineMarkdown(bulletMatch ? bulletMatch[1]! : line);
    if (!cleaned) continue;
    const clipped = cleaned.length > 110 ? cleaned.slice(0, 107).trimEnd() + '…' : cleaned;
    if (seen.has(clipped)) continue;
    seen.add(clipped);
    if (bulletMatch) {
      bullets.push(clipped);
      if (bullets.length >= maxItems) return bullets;
    } else if (paragraphs.length < maxItems) {
      paragraphs.push(clipped);
    }
  }
  return bullets.length > 0 ? bullets : paragraphs.slice(0, maxItems);
}

export function extractActionableSettingsLinks(
  notes: string | null | undefined,
  options?: WhatsNewRouteOptions & { maxLinks?: number },
): ActionableSettingsLink[] {
  const maxLinks = options?.maxLinks ?? 3;
  if (!notes || maxLinks <= 0) return [];
  const seen = new Set<WhatsNewSettingsRoute>();
  const result: ActionableSettingsLink[] = [];

  const pushRoute = (route: WhatsNewSettingsRoute) => {
    if (seen.has(route) || result.length >= maxLinks) return;
    if (!isAllowedSettingsRoute(route, options)) return;
    seen.add(route);
    result.push({ route, labelKey: ROUTE_LABEL_KEYS[route] });
  };

  for (const match of notes.matchAll(/maka-settings:\/\/([a-z0-9-]+)/gi)) {
    const parsed = parseSafeInternalSettingsRoute('maka-settings://' + match[1], options);
    if (parsed) pushRoute(parsed);
  }

  for (const entry of KEYWORD_ROUTES) {
    if (result.length >= maxLinks) break;
    if (entry.pattern.test(notes)) {
      pushRoute(entry.route);
    }
  }

  return result;
}
