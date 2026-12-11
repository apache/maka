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
export const MAX_CACHED_NOTES_ENTRIES = 5;
export const WHATS_NEW_STORAGE_LAST_SEEN_KEY = 'maka.whatsNew.lastSeenVersion';
export const WHATS_NEW_STORAGE_NOTES_CACHE_KEY = 'maka.whatsNew.cachedNotes';
export const DEFAULT_RELEASES_URL = 'https://github.com/apache/maka/releases';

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
  isWeb?: boolean;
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

type ParsedSemver = {
  major: number;
  minor: number;
  patch: number;
  prerelease: readonly (number | string)[];
};

const SEMVER_RE =
  /^v?(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+[0-9A-Za-z.-]+)?$/;

export function parseSemver(raw: string | null | undefined): ParsedSemver | null {
  if (typeof raw !== 'string') return null;
  const match = SEMVER_RE.exec(raw.trim());
  if (!match) return null;
  const major = Number(match[1]);
  const minor = Number(match[2]);
  const patch = Number(match[3]);
  if (
    !Number.isSafeInteger(major) ||
    !Number.isSafeInteger(minor) ||
    !Number.isSafeInteger(patch)
  ) {
    return null;
  }
  const prerelease = match[4]
    ? match[4].split('.').map((part) => (/^\d+$/.test(part) ? Number(part) : part))
    : [];
  return { major, minor, patch, prerelease };
}

export function compareSemver(a: string, b: string): number | null {
  const pa = parseSemver(a);
  const pb = parseSemver(b);
  if (!pa || !pb) return null;
  if (pa.major !== pb.major) return pa.major - pb.major;
  if (pa.minor !== pb.minor) return pa.minor - pb.minor;
  if (pa.patch !== pb.patch) return pa.patch - pb.patch;
  const aPre = pa.prerelease;
  const bPre = pb.prerelease;
  if (aPre.length === 0 && bPre.length === 0) return 0;
  if (aPre.length === 0) return 1;
  if (bPre.length === 0) return -1;
  const len = Math.min(aPre.length, bPre.length);
  for (let i = 0; i < len; i++) {
    const x = aPre[i]!;
    const y = bPre[i]!;
    if (x === y) continue;
    if (typeof x === 'number' && typeof y === 'number') return x - y;
    if (typeof x === 'number') return -1;
    if (typeof y === 'number') return 1;
    return x < y ? -1 : 1;
  }
  return aPre.length - bPre.length;
}

export function isVersionUpgrade(
  previousSeenVersion: string | null | undefined,
  currentVersion: string | null | undefined,
): boolean {
  if (!previousSeenVersion || !currentVersion) return false;
  const prev = previousSeenVersion.trim();
  const curr = currentVersion.trim();
  if (!prev || !curr || prev === curr) return false;
  const cmp = compareSemver(curr, prev);
  return cmp !== null && cmp > 0;
}

export function sanitizeWhatsNewExternalUrl(raw: string | null | undefined): string | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length !== raw.length) return null;
  for (let i = 0; i < trimmed.length; i++) {
    const code = trimmed.charCodeAt(i);
    if (code <= 0x20 || code === 0x7f) return null;
  }
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== 'https:') return null;
    if (!parsed.hostname || parsed.username || parsed.password) return null;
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
  if (options?.isWeb && route === 'system-permissions') return false;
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

export function sanitizeReleaseNotesMarkdown(raw: string | null | undefined): string {
  if (typeof raw !== 'string') return '';
  let text = raw.replace(/\r\n?/g, '\n').replace(/<!--[\s\S]*?-->/g, '');
  if (text.length > MAX_RELEASE_NOTES_CHARS) {
    text = text.slice(0, MAX_RELEASE_NOTES_CHARS);
  }
  text = text.replace(/!\[([^\]]*)\]\([^)]*\)/g, (_match, alt: string) => alt.trim());
  text = text.replace(
    /\[([^\]]+)\]\(([^)\s]+)(?:\s+"[^"]*")?\)/g,
    (_match, label: string, target: string) => {
      const resolved = resolveWhatsNewLink(target);
      if (!resolved) return label;
      return resolved.kind === 'external'
        ? '[' + label + '](' + resolved.url + ')'
        : '[' + label + '](maka-settings://' + resolved.route + ')';
    },
  );
  return text.replace(/\n{3,}/g, '\n\n').trim();
}

const INLINE_CODE_RE = /\x60([^\x60]+)\x60/g;
const CODE_FENCE = '\x60\x60\x60';

function stripInlineMarkdown(line: string): string {
  return line
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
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
  for (const rawLine of sanitized.split('\n')) {
    const line = rawLine.trim();
    if (
      !line ||
      line.startsWith('#') ||
      line.startsWith(CODE_FENCE) ||
      line === '---' ||
      line === '***'
    ) {
      continue;
    }
    const bulletMatch = /^(?:[-*+]|\d+\.)\s+(.+)$/.exec(line);
    const cleaned = stripInlineMarkdown(bulletMatch ? bulletMatch[1]! : line);
    if (!cleaned) continue;
    const clipped = cleaned.length > 110 ? cleaned.slice(0, 107).trimEnd() + '…' : cleaned;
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

export type KeyValueStorage = {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
};

export type CachedReleaseNotesEntry = {
  version: string;
  notes: string;
  url?: string | null;
};

export type StorageWhatsNewState = {
  currentVersion: string;
  previousVersion: string | null;
  shouldPresent: boolean;
  notes: string | null;
  releaseUrl: string;
};

function parseNotesCache(raw: string | null): Record<string, CachedReleaseNotesEntry> {
  if (!raw) return {};
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {};
    const out: Record<string, CachedReleaseNotesEntry> = {};
    for (const [key, val] of Object.entries(parsed as Record<string, unknown>)) {
      if (!val || typeof val !== 'object') continue;
      const entry = val as Record<string, unknown>;
      if (typeof entry.notes !== 'string' || !entry.notes.trim()) continue;
      out[key] = {
        version: key,
        notes: entry.notes.slice(0, MAX_RELEASE_NOTES_CHARS),
        url: sanitizeWhatsNewExternalUrl(typeof entry.url === 'string' ? entry.url : null),
      };
    }
    return out;
  } catch {
    return {};
  }
}

export function createWhatsNewStorageStateMachine(
  storage: KeyValueStorage,
  options: {
    currentVersion: string;
    defaultReleaseUrl?: string;
  },
) {
  const currentVersion = options.currentVersion.trim();
  const defaultReleaseUrl =
    sanitizeWhatsNewExternalUrl(options.defaultReleaseUrl) ?? DEFAULT_RELEASES_URL;

  const evaluateOnStartup = async (): Promise<StorageWhatsNewState> => {
    const [lastSeenRaw, cacheRaw] = await Promise.all([
      storage.getItem(WHATS_NEW_STORAGE_LAST_SEEN_KEY),
      storage.getItem(WHATS_NEW_STORAGE_NOTES_CACHE_KEY),
    ]);
    const cache = parseNotesCache(cacheRaw);
    const cached = cache[currentVersion];
    const releaseUrl = cached?.url ?? defaultReleaseUrl;
    const notes = cached?.notes ?? null;
    const lastSeen = lastSeenRaw?.trim() || null;

    if (!lastSeen) {
      if (currentVersion) {
        await storage.setItem(WHATS_NEW_STORAGE_LAST_SEEN_KEY, currentVersion);
      }
      return {
        currentVersion,
        previousVersion: null,
        shouldPresent: false,
        notes,
        releaseUrl,
      };
    }

    if (isVersionUpgrade(lastSeen, currentVersion)) {
      return {
        currentVersion,
        previousVersion: lastSeen,
        shouldPresent: true,
        notes,
        releaseUrl,
      };
    }

    return {
      currentVersion,
      previousVersion: null,
      shouldPresent: false,
      notes,
      releaseUrl,
    };
  };

  const cacheReleaseNotes = async (
    version: string,
    notes: string,
    url?: string | null,
  ): Promise<void> => {
    const cleanVersion = version.trim();
    const cleanNotes = notes.trim().slice(0, MAX_RELEASE_NOTES_CHARS);
    if (!cleanVersion || !cleanNotes) return;
    const cache = parseNotesCache(await storage.getItem(WHATS_NEW_STORAGE_NOTES_CACHE_KEY));
    cache[cleanVersion] = {
      version: cleanVersion,
      notes: cleanNotes,
      url: sanitizeWhatsNewExternalUrl(url ?? null),
    };
    const keys = Object.keys(cache);
    while (keys.length > MAX_CACHED_NOTES_ENTRIES) {
      keys.sort((a, b) => compareSemver(a, b) ?? a.localeCompare(b));
      const victim = keys.find((k) => k !== currentVersion && k !== cleanVersion);
      if (!victim) break;
      delete cache[victim];
      keys.splice(keys.indexOf(victim), 1);
    }
    await storage.setItem(WHATS_NEW_STORAGE_NOTES_CACHE_KEY, JSON.stringify(cache));
  };

  const dismiss = async (): Promise<void> => {
    if (!currentVersion) return;
    await storage.setItem(WHATS_NEW_STORAGE_LAST_SEEN_KEY, currentVersion);
  };

  return {
    evaluateOnStartup,
    cacheReleaseNotes,
    dismiss,
  };
}
