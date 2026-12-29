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

import type {
  AgentDirectories,
  AgentDirectoryPage,
  AgentImportChange,
  AgentImportEntry,
  AgentImportLocation,
  AgentImportResult,
  AgentImportSource,
  AgentImportsPage,
  AgentImportsRead,
} from '../../../../packages/plugin-sdk/src/index.js';
const DAY_MS = 24 * 60 * 60 * 1000;

export type ImportToolKind = AgentImportLocation['kind'];

export type ImportProbeId = ImportToolKind | 'claude_desktop';

export type ImportToolFilter = 'all' | ImportToolKind;

export type ImportTimeBucket = 'today' | 'yesterday' | 'this_week' | 'earlier';

export interface ImportToolSpec {
  readonly kind: ImportToolKind;
  readonly label: string;
  readonly defaultSegments: readonly string[];
  readonly defaultDatabase?: string;
}

export interface ImportDefaultProbe {
  readonly id: ImportProbeId;
  readonly kind: ImportToolKind;
  readonly label: string;
  readonly candidates: {
    readonly windows: readonly (readonly string[])[];
    readonly posix: readonly (readonly string[])[];
  };
  readonly defaultDatabase?: string;
  readonly needsDatabase?: true;
}

const MAKA_02_FOLDER = ['Maka', 'workspaces', 'default'];

export const IMPORT_TOOLS: readonly ImportToolSpec[] = [
  {
    kind: 'claude_code',
    label: 'Claude Code',
    defaultSegments: ['.claude'],
  },
  {
    kind: 'codex',
    label: 'Codex',
    defaultSegments: ['.codex'],
  },
  {
    kind: 'open_code',
    label: 'OpenCode',
    defaultSegments: ['.local', 'share', 'opencode'],
    defaultDatabase: 'opencode.db',
  },
  {
    kind: 'antigravity',
    label: 'Antigravity',
    defaultSegments: ['.gemini', 'antigravity'],
  },
  {
    kind: 'deepseek_harness',
    label: 'DeepSeek Harness',
    defaultSegments: ['.dsh'],
  },
  {
    kind: 'maka02',
    label: 'Maka 0.2',
    defaultSegments: ['…', ...MAKA_02_FOLDER],
  },
];

export const IMPORT_DEFAULT_PROBES: readonly ImportDefaultProbe[] = [
  {
    id: 'claude_code',
    kind: 'claude_code',
    label: 'Claude Code',
    candidates: {
      windows: [['.claude']],
      posix: [['.claude']],
    },
  },
  {
    id: 'claude_desktop',
    kind: 'claude_code',
    label: 'Claude Desktop',
    candidates: {
      windows: [
        ['AppData', 'Roaming', 'Claude', 'local-agent-mode-sessions'],
        [
          'AppData',
          'Local',
          'Packages',
          'Claude_pzs8sxrjxfjjc',
          'LocalCache',
          'Roaming',
          'Claude',
          'local-agent-mode-sessions',
        ],
        ['AppData', 'Local', 'Claude-3p', 'local-agent-mode-sessions'],
        ['AppData', 'Local', 'Claude', 'local-agent-mode-sessions'],
      ],
      posix: [
        ['Library', 'Application Support', 'Claude', 'local-agent-mode-sessions'],
        ['Library', 'Application Support', 'Claude-3p', 'local-agent-mode-sessions'],
        ['.config', 'Claude', 'local-agent-mode-sessions'],
        ['.config', 'Claude-3p', 'local-agent-mode-sessions'],
      ],
    },
  },
  {
    id: 'codex',
    kind: 'codex',
    label: 'Codex',
    candidates: {
      windows: [['.codex']],
      posix: [['.codex']],
    },
  },
  {
    id: 'open_code',
    kind: 'open_code',
    label: 'OpenCode',
    candidates: {
      windows: [['.local', 'share', 'opencode']],
      posix: [['.local', 'share', 'opencode']],
    },
    defaultDatabase: 'opencode.db',
    needsDatabase: true,
  },
  {
    id: 'antigravity',
    kind: 'antigravity',
    label: 'Antigravity',
    candidates: {
      windows: [['.gemini', 'antigravity']],
      posix: [['.gemini', 'antigravity']],
    },
  },
  {
    id: 'deepseek_harness',
    kind: 'deepseek_harness',
    label: 'DeepSeek Harness',
    candidates: {
      windows: [['.dsh']],
      posix: [['.dsh']],
    },
  },
  {
    id: 'maka02',
    kind: 'maka02',
    label: 'Maka 0.2',
    candidates: {
      windows: [['AppData', 'Roaming', ...MAKA_02_FOLDER]],
      posix: [
        ['Library', 'Application Support', ...MAKA_02_FOLDER],
        ['.config', ...MAKA_02_FOLDER],
      ],
    },
    needsDatabase: true,
  },
];

function isWindowsImportPath(path: string): boolean {
  return path.includes('\\') || /^[a-zA-Z]:/.test(path);
}

export function inferImportProbeId(
  source: Pick<AgentImportSource, 'name' | 'location'>,
): ImportProbeId {
  if (source.location.kind !== 'claude_code') {
    return source.location.kind;
  }
  const normalized = source.location.path.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();
  if (
    normalized.endsWith('/local-agent-mode-sessions') ||
    normalized.includes('/local-agent-mode-sessions/') ||
    normalized.endsWith('/application support/claude') ||
    normalized.endsWith('/application support/claude-3p') ||
    normalized.endsWith('/appdata/roaming/claude') ||
    normalized.endsWith('/appdata/local/claude') ||
    normalized.endsWith('/appdata/local/claude-3p') ||
    normalized.endsWith('/localcache/roaming/claude') ||
    normalized.endsWith('/localcache/roaming/claude-3p') ||
    normalized.endsWith('/.config/claude') ||
    normalized.endsWith('/.config/claude-3p') ||
    source.name === 'Claude Desktop'
  ) {
    return 'claude_desktop';
  }
  return 'claude_code';
}

export function importToolSpec(kind: ImportToolKind): ImportToolSpec {
  return IMPORT_TOOLS.find((tool) => tool.kind === kind) ?? IMPORT_TOOLS[0]!;
}

export function importToolDefaultPathHint(spec: ImportToolSpec): string {
  return `~/${spec.defaultSegments.join('/')}`;
}

export interface ImportSettingsPageTarget {
  readonly section?: 'sources';
  readonly cwd?: string;
  readonly workspacePath?: string;
}

export function encodeImportSettingsPage(target?: ImportSettingsPageTarget): string {
  if (!target) return 'imports';
  if (target.section === 'sources') return 'imports#sources';
  const cwd = target.cwd?.trim();
  const workspacePath = target.workspacePath?.trim();
  if (!cwd && !workspacePath) return 'imports';
  const payload: { cwd?: string; workspacePath?: string } = {};
  if (cwd) payload.cwd = cwd;
  if (workspacePath) payload.workspacePath = workspacePath;
  return `imports#${encodeURIComponent(JSON.stringify(payload))}`;
}

export function parseImportSettingsPage(page: string | undefined): ImportSettingsPageTarget | null {
  if (!page) return null;
  const hashIndex = page.indexOf('#');
  const routeId = hashIndex < 0 ? page : page.slice(0, hashIndex);
  if (routeId !== 'imports') return null;
  if (hashIndex < 0) return {};
  const fragment = page.slice(hashIndex + 1).trim();
  if (!fragment) return {};
  if (fragment === 'sources') return { section: 'sources' };
  try {
    const parsed = JSON.parse(decodeURIComponent(fragment)) as {
      cwd?: unknown;
      workspacePath?: unknown;
    };
    const cwd =
      typeof parsed?.cwd === 'string' && parsed.cwd.trim() ? parsed.cwd.trim() : undefined;
    const workspacePath =
      typeof parsed?.workspacePath === 'string' && parsed.workspacePath.trim()
        ? parsed.workspacePath.trim()
        : undefined;
    return { ...(cwd ? { cwd } : {}), ...(workspacePath ? { workspacePath } : {}) };
  } catch {
    return {};
  }
}

export function buildImportLocation(
  kind: ImportToolKind,
  path: string,
  database = 'opencode.db',
): AgentImportLocation {
  if (kind === 'open_code') {
    return { kind: 'open_code', path, database };
  }
  return { kind, path };
}

export function joinImportPath(rootPath: string, segments: readonly string[]): string {
  const isWindows = isWindowsImportPath(rootPath);
  const sep = isWindows ? '\\' : '/';
  let base = rootPath;
  while (base.length > 1 && (base.endsWith('/') || base.endsWith('\\'))) {
    if (isWindows && base.length === 3 && base[1] === ':') break;
    base = base.slice(0, -1);
  }
  if (!segments.length) return base;
  const suffix = segments.join(sep);
  if (base === '/' || base === '\\' || (isWindows && base.length === 3 && base[1] === ':')) {
    return `${base}${suffix}`;
  }
  return `${base}${sep}${suffix}`;
}

export function importEntryKey(
  sourceId: string,
  entry: Pick<AgentImportEntry, 'id' | 'path'>,
): string {
  return `${sourceId}:${entry.id}:${entry.path}`;
}

export interface ImportCatalogItem {
  readonly key: string;
  readonly source: AgentImportSource;
  readonly tool: ImportToolKind;
  readonly entry: AgentImportEntry;
}

export interface ImportEntryGroup {
  readonly bucket: ImportTimeBucket;
  readonly items: readonly ImportCatalogItem[];
}

export function mergeCatalogItems(items: readonly ImportCatalogItem[]): ImportCatalogItem[] {
  const seen = new Map<string, ImportCatalogItem>();
  for (const item of items) {
    seen.set(item.key, item);
  }
  return [...seen.values()].sort((a, b) => {
    const timeDiff = (b.entry.updatedAt ?? 0) - (a.entry.updatedAt ?? 0);
    if (timeDiff !== 0) return timeDiff;
    const sourceDiff = a.source.id.localeCompare(b.source.id);
    if (sourceDiff !== 0) return sourceDiff;
    return a.entry.id.localeCompare(b.entry.id);
  });
}

export function importTimeBucket(updatedAt: number | null, now = Date.now()): ImportTimeBucket {
  if (updatedAt === null || !Number.isFinite(updatedAt) || updatedAt <= 0) {
    return 'earlier';
  }
  const todayStart = new Date(now);
  todayStart.setHours(0, 0, 0, 0);
  const todayMs = todayStart.getTime();
  if (updatedAt >= todayMs) return 'today';
  if (updatedAt >= todayMs - DAY_MS) return 'yesterday';
  if (updatedAt >= todayMs - 6 * DAY_MS) return 'this_week';
  return 'earlier';
}

const BUCKET_ORDER: readonly ImportTimeBucket[] = ['today', 'yesterday', 'this_week', 'earlier'];

export function groupImportEntries(
  items: readonly ImportCatalogItem[],
  now = Date.now(),
): ImportEntryGroup[] {
  const buckets = new Map<ImportTimeBucket, ImportCatalogItem[]>();
  for (const item of items) {
    const bucket = importTimeBucket(item.entry.updatedAt, now);
    const list = buckets.get(bucket);
    if (list) list.push(item);
    else buckets.set(bucket, [item]);
  }
  const groups: ImportEntryGroup[] = [];
  for (const bucket of BUCKET_ORDER) {
    const list = buckets.get(bucket);
    if (list && list.length > 0) {
      groups.push({ bucket, items: list });
    }
  }
  return groups;
}

export function formatImportBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return '0 B';
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export interface ImportToolPreviewDisplay {
  readonly name?: string;
  readonly snippet: string;
  readonly body: string;
}

function compactPreviewLine(value: string, maxLength = 96): string {
  const compact = value.replace(/\s+/g, ' ').trim();
  return compact.length > maxLength ? compact.slice(0, maxLength) + '…' : compact;
}

function unwrapSerdeEnvelope(raw: string): { compact: string; formatted: string } {
  const trimmed = raw.trim();
  if (!trimmed.startsWith('{')) {
    return { compact: compactPreviewLine(raw), formatted: raw };
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch {
    return { compact: compactPreviewLine(raw), formatted: raw };
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    return { compact: compactPreviewLine(raw), formatted: raw };
  }
  const obj = parsed as Record<string, unknown>;
  const keys = Object.keys(obj);

  if (
    keys.length === 2 &&
    typeof obj.kind === 'string' &&
    (obj.kind === 'json' || obj.kind === 'raw' || obj.kind === 'text') &&
    'data' in obj
  ) {
    const inner = obj.data;
    if (typeof inner === 'string') {
      return { compact: compactPreviewLine(inner), formatted: inner };
    }
    return {
      compact: compactPreviewLine(JSON.stringify(inner)),
      formatted: JSON.stringify(inner, null, 2),
    };
  }

  if (keys.length === 2 && typeof obj.format === 'string' && 'value' in obj) {
    const format = obj.format;
    const inner = obj.value;
    if (
      (format === 'text' || format === 'errorText' || format === 'error_text') &&
      typeof inner === 'string'
    ) {
      return { compact: compactPreviewLine(inner), formatted: inner };
    }
    if (format === 'json' || format === 'errorJson' || format === 'error_json') {
      if (typeof inner === 'string') {
        return { compact: compactPreviewLine(inner), formatted: inner };
      }
      return {
        compact: compactPreviewLine(JSON.stringify(inner)),
        formatted: JSON.stringify(inner, null, 2),
      };
    }
    if (format === 'content' && Array.isArray(inner)) {
      const texts = inner
        .map((part) => {
          if (!part || typeof part !== 'object') return null;
          const record = part as Record<string, unknown>;
          if (typeof record.text === 'string') return record.text;
          if (typeof record.value === 'string') return record.value;
          return null;
        })
        .filter((part): part is string => part !== null);
      if (texts.length > 0 && texts.length === inner.length) {
        const joined = texts.join('\n');
        return { compact: compactPreviewLine(joined), formatted: joined };
      }
      return {
        compact: compactPreviewLine(JSON.stringify(inner)),
        formatted: JSON.stringify(inner, null, 2),
      };
    }
  }

  return { compact: compactPreviewLine(raw), formatted: raw };
}

export function formatImportToolPreview(
  kind: 'tool_call' | 'tool_result',
  raw: string,
): ImportToolPreviewDisplay {
  if (kind === 'tool_call') {
    const newline = raw.indexOf('\n');
    if (newline > 0) {
      const name = raw.slice(0, newline).trim();
      const rest = raw.slice(newline + 1);
      if (name && !name.startsWith('{') && !name.startsWith('[')) {
        const unwrapped = unwrapSerdeEnvelope(rest);
        const body = unwrapped.formatted ? name + '\n' + unwrapped.formatted : name;
        const snippet = unwrapped.compact ? name + ' · ' + unwrapped.compact : name;
        return { name, snippet: compactPreviewLine(snippet), body };
      }
    }
  }
  const unwrapped = unwrapSerdeEnvelope(raw);
  return { snippet: unwrapped.compact, body: unwrapped.formatted };
}

export interface ImportBackendClient {
  importDirectories(input: AgentDirectories): Promise<AgentDirectoryPage>;
  imports(input: AgentImportsRead): Promise<AgentImportsPage>;
  mutate(
    input: AgentImportChange,
    options?: { readonly operationId?: string },
  ): Promise<AgentImportResult>;
}

export interface ImportSourcesSnapshot {
  readonly revision: number;
  readonly sources: readonly AgentImportSource[];
  readonly probed?: boolean;
}

const VALID_IMPORT_PROBE_IDS = new Set<string>(IMPORT_DEFAULT_PROBES.map((probe) => probe.id));

export function parseProbedImportTools(raw: string | null): Set<ImportProbeId> {
  const result = new Set<ImportProbeId>();
  if (!raw) return result;
  try {
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return result;
    for (const item of parsed) {
      if (typeof item === 'string' && VALID_IMPORT_PROBE_IDS.has(item)) {
        result.add(item as ImportProbeId);
      }
    }
  } catch {
    // Ignore malformed persisted probe state.
  }
  return result;
}

export function serializeProbedImportTools(tools: Iterable<ImportProbeId>): string {
  const unique = new Set<ImportProbeId>();
  for (const tool of tools) {
    if (VALID_IMPORT_PROBE_IDS.has(tool)) {
      unique.add(tool);
    }
  }
  return JSON.stringify([...unique]);
}

function sameSourceLocation(source: AgentImportSource, location: AgentImportLocation): boolean {
  if (source.location.kind !== location.kind || source.location.path !== location.path) {
    return false;
  }
  if (source.location.kind === 'open_code' && location.kind === 'open_code') {
    return source.location.database === location.database;
  }
  return true;
}

async function rollbackAddedSource(
  client: ImportBackendClient,
  sourceId: string,
  revision: number,
  sources: AgentImportSource[],
): Promise<ImportSourcesSnapshot> {
  let currentRev = revision;
  let currentSources = sources;
  for (let attempt = 0; attempt < 2; attempt += 1) {
    try {
      const removed = await client.mutate({
        kind: 'remove_source',
        revision: currentRev,
        id: sourceId,
      });
      if (removed.kind === 'sources') {
        return { revision: removed.revision, sources: [...removed.sources] };
      }
      if (removed.kind !== 'changed' || attempt > 0) {
        return { revision: currentRev, sources: currentSources };
      }
      const latest = await client.imports({ kind: 'sources' });
      if (latest.kind !== 'sources') {
        return { revision: currentRev, sources: currentSources };
      }
      currentRev = latest.revision;
      currentSources = [...latest.sources];
      if (!currentSources.some((source) => source.id === sourceId)) {
        return { revision: currentRev, sources: currentSources };
      }
    } catch {
      return { revision: currentRev, sources: currentSources };
    }
  }
  return { revision: currentRev, sources: currentSources };
}

export async function probeDefaultImportSources(
  client: ImportBackendClient,
  initialRevision: number,
  isCurrent: () => boolean,
  options?: {
    readonly existingSources?: readonly AgentImportSource[];
    readonly skipTools?: ReadonlySet<ImportProbeId>;
  },
): Promise<ImportSourcesSnapshot> {
  let revision = initialRevision;
  let sources: AgentImportSource[] = [...(options?.existingSources ?? [])];

  const foundProbes = new Set<ImportProbeId>(options?.skipTools ?? []);
  for (const source of sources) {
    foundProbes.add(inferImportProbeId(source));
  }
  if (IMPORT_DEFAULT_PROBES.every((probe) => foundProbes.has(probe.id))) {
    return { revision, sources, probed: true };
  }

  let rootsPage: AgentDirectoryPage;
  try {
    rootsPage = await client.importDirectories({ kind: 'roots' });
  } catch {
    return { revision, sources, probed: false };
  }
  if (!isCurrent() || rootsPage.kind !== 'roots' || rootsPage.roots.length === 0) {
    return { revision, sources, probed: false };
  }

  for (const root of rootsPage.roots) {
    const isWindows = isWindowsImportPath(root.path);
    for (const probe of IMPORT_DEFAULT_PROBES) {
      if (!isCurrent()) return { revision, sources, probed: false };
      if (foundProbes.has(probe.id)) continue;

      const candidateList = isWindows ? probe.candidates.windows : probe.candidates.posix;
      let resolvedPath: string | null = null;
      for (const segments of candidateList) {
        if (!isCurrent()) return { revision, sources, probed: false };
        const candidatePath = joinImportPath(root.path, segments);
        let dirPage: AgentDirectoryPage;
        try {
          dirPage = await client.importDirectories({
            kind: 'children',
            path: candidatePath,
            after: null,
          });
        } catch {
          continue;
        }
        if (!isCurrent()) return { revision, sources, probed: false };
        if (dirPage.kind !== 'children') continue;
        if (resolvedPath === null) {
          resolvedPath = dirPage.directory.path;
        }
        if (dirPage.children.length > 0 || candidateList.length === 1) {
          resolvedPath = dirPage.directory.path;
          break;
        }
      }

      if (resolvedPath === null) continue;

      const location = buildImportLocation(probe.kind, resolvedPath, probe.defaultDatabase);
      if (sources.some((source) => sameSourceLocation(source, location))) {
        foundProbes.add(probe.id);
        continue;
      }

      let added: AgentImportSource | undefined;
      let alreadyPresent = false;
      for (let attempt = 0; attempt < 2; attempt += 1) {
        const previousIds = new Set(sources.map((source) => source.id));
        let saved: AgentImportResult;
        try {
          saved = await client.mutate({
            kind: 'save_source',
            revision,
            id: null,
            name: probe.label,
            location,
          });
        } catch {
          break;
        }
        if (saved.kind === 'sources') {
          added = saved.sources.find((source) => !previousIds.has(source.id));
          revision = saved.revision;
          sources = [...saved.sources];
          break;
        }
        if (saved.kind !== 'changed' || attempt > 0) {
          break;
        }
        let latest: AgentImportsPage;
        try {
          latest = await client.imports({ kind: 'sources' });
        } catch {
          break;
        }
        if (latest.kind !== 'sources') {
          break;
        }
        revision = latest.revision;
        sources = [...latest.sources];
        if (
          sources.some(
            (source) =>
              sameSourceLocation(source, location) || inferImportProbeId(source) === probe.id,
          )
        ) {
          alreadyPresent = true;
          break;
        }
        if (!isCurrent()) {
          return { revision, sources, probed: false };
        }
      }

      if (alreadyPresent) {
        foundProbes.add(probe.id);
        continue;
      }
      if (!added) {
        if (!isCurrent()) return { revision, sources, probed: false };
        continue;
      }

      if (probe.needsDatabase) {
        // Always verify and roll back an unreadable auto-registered database source
        // even if the caller closed the dialog or switched computers mid-probe.
        let verified = false;
        try {
          const check = await client.imports({
            kind: 'catalog',
            source: { id: added.id, revision },
            query: { text: '', cwd: null, includeArchived: true, cursor: null },
          });
          verified = check.kind === 'catalog';
        } catch {
          verified = false;
        }
        if (!verified) {
          const rolledBack = await rollbackAddedSource(client, added.id, revision, sources);
          revision = rolledBack.revision;
          sources = [...rolledBack.sources];
          if (!isCurrent()) return { revision, sources, probed: false };
          continue;
        }
      }

      if (!isCurrent()) return { revision, sources, probed: false };
      foundProbes.add(probe.id);
    }
  }

  return { revision, sources, probed: true };
}

export type ImportPreviewFailureKey =
  | 'This conversation format is not supported or the file is damaged.'
  | 'This conversation source is currently unavailable.'
  | 'Could not load conversation preview.';

export function describeImportPreviewFailure(page: {
  readonly kind: string;
  readonly detail?: string | null;
}): { readonly key: ImportPreviewFailureKey; readonly detail: string } {
  const detail = typeof page.detail === 'string' ? page.detail.trim() : '';
  if (page.kind === 'invalid') {
    return {
      key: 'This conversation format is not supported or the file is damaged.',
      detail,
    };
  }
  if (page.kind === 'unavailable') {
    return {
      key: 'This conversation source is currently unavailable.',
      detail,
    };
  }
  return {
    key: 'Could not load conversation preview.',
    detail,
  };
}
