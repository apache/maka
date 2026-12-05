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

import { signal } from 'nsh';
import type {
  AgentFileEntry,
  ServiceMethods,
  WorkspacePath,
} from '../../../../packages/plugin-sdk/src/index.js';

type NoteSummary = ServiceMethods['notes']['list']['output']['notes'][number];
type NoteDocument = ServiceMethods['notes']['create']['output']['note'];
type NotesEditOutput = ServiceMethods['notes']['edit']['output'];
type NotesStoreAssetOutput = ServiceMethods['notes']['storeAsset']['output'];
type NotesWatchEvent = ServiceMethods['notes']['watch']['output'];
import type { Host } from '../../../../products/maka/workbench/app/host';
import { settingsValue } from '../../../../products/maka/workbench/app/settingsOperations';
import {
  extractDocumentTitle,
  extractWikiLinks,
  parseFrontmatterMeta,
  updateFrontmatterStatus,
  type NoteFrontmatterMeta,
  type NoteStatus,
} from './markdownCodec';

export interface PersonalNote {
  id: string;
  title: string;
  uri: string;
  status: NoteStatus;
  tags: string[];
  priority?: string;
  links: string[];
  revision: string;
  updatedAt: number;
  content?: string;
}

export interface CollectionDocSummary {
  key: string;
  scope: 'personal' | 'workspace';
  title: string;
  subtitle: string;
  meta: NoteFrontmatterMeta;
  links: string[];
  personalId?: string;
  workspacePath?: WorkspacePath;
  workspaceLabel?: string;
}

function toNoteStatus(raw: string): NoteStatus {
  if (raw === 'done') return 'done';
  if (raw === 'in-progress') return 'in-progress';
  return 'todo';
}

function toPriority(raw: string | null | undefined): 'low' | 'medium' | 'high' | undefined {
  if (raw === 'low' || raw === 'medium' || raw === 'high') return raw;
  return undefined;
}

function summaryToPersonal(s: NoteSummary, cachedContent?: string): PersonalNote {
  return {
    id: s.id,
    title: s.title,
    uri: s.uri,
    status: toNoteStatus(s.status),
    tags: [...s.tags],
    priority: toPriority(s.priority),
    links: [...s.links],
    revision: s.revision,
    updatedAt: s.updatedAt,
    ...(cachedContent !== undefined ? { content: cachedContent } : {}),
  };
}

function docToPersonal(doc: NoteDocument): PersonalNote {
  const meta = parseFrontmatterMeta(doc.content);
  return {
    id: doc.id,
    title: doc.title,
    uri: doc.uri,
    status: meta.status,
    tags: meta.tags,
    priority: meta.priority,
    links: extractWikiLinks(doc.content),
    revision: doc.revision,
    updatedAt: doc.updatedAt,
    content: doc.content,
  };
}

function unwrapMutationReply<T>(attempt: { reply: unknown }): T {
  return settingsValue(attempt.reply) as T;
}

/**
 * Host-backed Personal Notes store talking directly to the Rust `maka.notes.Notes` service.
 * Notes are durable UTF-8 `.md` files on the Host state root, visible to Agents via
 * NoteList/NoteRead/NoteCreate/NoteEdit and synced live via `watch`.
 */
export const VIDEO_ASSET_EXT_RE = /\.(mp4|m4v|mov|webm|mkv|ogv)(\?.*)?$/i;

export interface PendingNoteDraft {
  readonly version: number;
  readonly markdown: string;
  readonly baseVersion: string | null;
  readonly hasConflict: boolean;
  readonly saveError: string | null;
}

interface RootDraftBucket {
  draftVersionCounter: number;
  readonly pendingDrafts: Map<string, PendingNoteDraft>;
  readonly discardedThrough: Map<string, number>;
  readonly rememberedTabDocs: Map<string, { readonly params: unknown; readonly doc: unknown }>;
}

function createRootDraftBucket(): RootDraftBucket {
  return {
    draftVersionCounter: 0,
    pendingDrafts: new Map(),
    discardedThrough: new Map(),
    rememberedTabDocs: new Map(),
  };
}

// Keyed by authoritative Host rootId so drafts & remembered tabs survive Root switches
// on Web while remaining strictly isolated across distinct Roots.
const draftBucketsByRoot = new Map<string, RootDraftBucket>();

export function createPersonalNotesStore(host: Host) {
  const notes = signal<readonly PersonalNote[]>([]);
  const loaded = signal(false);
  const contentCache = new Map<string, { revision: string; content: string }>();
  const assetDataUriCache = new Map<string, string>();
  const assetPlaybackUrlCache = new Map<string, string>();
  let bucket: RootDraftBucket = createRootDraftBucket();
  let boundRootId: string | null = null;
  const watchers = new Set<(event: NotesWatchEvent) => void>();
  let watchSub: Awaited<ReturnType<Host['subscribe']>> | null = null;
  let watchStarted = false;

  const bindRootBucket = (rootId: string | null | undefined) => {
    if (!rootId || rootId === '__web__' || rootId === boundRootId) return;
    let target = draftBucketsByRoot.get(rootId);
    if (!target) {
      target = createRootDraftBucket();
      draftBucketsByRoot.set(rootId, target);
    }
    if (boundRootId === null) {
      target.draftVersionCounter = Math.max(target.draftVersionCounter, bucket.draftVersionCounter);
      for (const [k, v] of bucket.pendingDrafts) {
        const cur = target.pendingDrafts.get(k);
        if (!cur || cur.version <= v.version) target.pendingDrafts.set(k, v);
      }
      for (const [k, v] of bucket.discardedThrough) {
        const cur = target.discardedThrough.get(k) ?? 0;
        if (v > cur) target.discardedThrough.set(k, v);
      }
      for (const [k, v] of bucket.rememberedTabDocs) {
        target.rememberedTabDocs.set(k, v);
      }
    }
    bucket = target;
    boundRootId = rootId;
  };

  bindRootBucket(host.rootId);

  const refresh = async (): Promise<readonly PersonalNote[]> => {
    try {
      const res = await host.query('notes', 'list', {});
      bindRootBucket(res?.rootId);
      const list = (res?.notes ?? []).map((s) => {
        const cached = contentCache.get(s.id);
        return summaryToPersonal(
          s,
          cached && cached.revision === s.revision ? cached.content : undefined,
        );
      });
      notes.set(list);
      loaded.set(true);
      return list;
    } catch {
      loaded.set(true);
      return notes();
    }
  };

  const ensureWatching = () => {
    if (watchStarted) return;
    watchStarted = true;
    void (async () => {
      try {
        const sub = await host.subscribe('notes', 'watch', {});
        watchSub = sub;
        while (watchSub === sub) {
          const event = (await sub.next()) as NotesWatchEvent | null;
          if (!event) break;
          if (event.kind === 'deleted') {
            contentCache.delete(event.id);
          } else if (event.kind === 'changed') {
            const cached = contentCache.get(event.id);
            if (cached && cached.revision !== event.revision) {
              contentCache.delete(event.id);
            }
          }
          void refresh();
          for (const listener of watchers) {
            try {
              listener(event);
            } catch {
              // Isolate watcher errors.
            }
          }
        }
      } catch {
        watchStarted = false;
      }
    })();
  };

  const ready = refresh().then(() => {
    ensureWatching();
  });

  const onWatch = (listener: (event: NotesWatchEvent) => void): (() => void) => {
    ensureWatching();
    watchers.add(listener);
    return () => {
      watchers.delete(listener);
    };
  };

  const readNote = async (id: string): Promise<NoteDocument | null> => {
    const res = await host.query('notes', 'read', { id });
    const doc = res?.note ?? null;
    if (doc) {
      contentCache.set(doc.id, { revision: doc.revision, content: doc.content });
      const mapped = docToPersonal(doc);
      notes.set(
        [mapped, ...notes().filter((n) => n.id !== doc.id)].sort(
          (a, b) => b.updatedAt - a.updatedAt,
        ),
      );
    }
    return doc;
  };

  const createNote = async (title = 'Untitled', content?: string): Promise<PersonalNote> => {
    const attempt = await host.settingsMutation('notes', 'create', {
      title,
      ...(content !== undefined ? { content } : {}),
    });
    const out = unwrapMutationReply<{ note: NoteDocument }>(attempt);
    if (!out?.note) throw new Error('Unable to create note on Host.');
    const doc = out.note;
    contentCache.set(doc.id, { revision: doc.revision, content: doc.content });
    const created = docToPersonal(doc);
    notes.set([created, ...notes().filter((n) => n.id !== doc.id)]);
    return created;
  };

  const editNote = async (
    id: string,
    content: string,
    expectedRevision?: string,
  ): Promise<NotesEditOutput> => {
    const attempt = await host.settingsMutation('notes', 'edit', {
      id,
      content,
      ...(expectedRevision ? { expectedRevision } : {}),
    });
    const out = unwrapMutationReply<NotesEditOutput>(attempt);
    if (!out) throw new Error('Unable to save note on Host.');
    if (out.kind === 'updated') {
      contentCache.set(out.note.id, { revision: out.note.revision, content: out.note.content });
      const updated = docToPersonal(out.note);
      notes.set([updated, ...notes().filter((n) => n.id !== out.note.id)]);
    }
    return out;
  };

  const setNoteStatus = async (id: string, status: NoteStatus): Promise<void> => {
    const doc = await readNote(id);
    if (!doc) return;
    const next = updateFrontmatterStatus(doc.content, status);
    await editNote(id, next, doc.revision);
  };

  const deleteNote = async (id: string): Promise<void> => {
    const attempt = await host.settingsMutation('notes', 'delete', { id });
    const out = unwrapMutationReply<{ deleted?: boolean }>(attempt);
    if (!out) throw new Error('Unable to delete note on Host.');
    contentCache.delete(id);
    notes.set(notes().filter((n) => n.id !== id));
  };

  const storeAsset = async (
    mimeType: string,
    dataBase64: string,
    filename?: string,
  ): Promise<NotesStoreAssetOutput> => {
    const attempt = await host.settingsMutation('notes', 'storeAsset', {
      mimeType,
      dataBase64,
      ...(filename ? { filename } : {}),
    });
    const out = unwrapMutationReply<NotesStoreAssetOutput>(attempt);
    if (!out) throw new Error('Unable to store note asset on Host.');
    if (!VIDEO_ASSET_EXT_RE.test(out.uri)) {
      assetDataUriCache.set(out.uri, `data:${out.mimeType};base64,${dataBase64}`);
    }
    if (out.playbackUrl) {
      assetPlaybackUrlCache.set(out.uri, out.playbackUrl);
    }
    return out;
  };

  const importAsset = async (path: string): Promise<NotesStoreAssetOutput> => {
    const attempt = await host.settingsMutation('notes', 'importAsset', { path });
    const out = unwrapMutationReply<NotesStoreAssetOutput>(attempt);
    if (!out?.uri) throw new Error('Unable to import dropped media asset into Host.');
    if (out.playbackUrl) {
      assetPlaybackUrlCache.set(out.uri, out.playbackUrl);
    }
    return out;
  };

  const resolveAssetPlaybackUrl = async (uri: string): Promise<string | null> => {
    if (!uri.startsWith('note-asset://')) return uri;
    const cached = assetPlaybackUrlCache.get(uri);
    if (cached) return cached;
    const id = uri.slice('note-asset://'.length);
    try {
      const res = await host.query('notes', 'resolveAsset', { id });
      const url = res?.asset?.playbackUrl;
      if (!url) return null;
      assetPlaybackUrlCache.set(uri, url);
      return url;
    } catch {
      return null;
    }
  };

  const resolveAssetDataUri = async (uri: string): Promise<string | null> => {
    if (!uri.startsWith('note-asset://')) return uri;
    if (VIDEO_ASSET_EXT_RE.test(uri)) return null;
    const cached = assetDataUriCache.get(uri);
    if (cached) return cached;
    const id = uri.slice('note-asset://'.length);
    try {
      const res = await host.query('notes', 'readAsset', { id });
      const asset = res?.asset;
      if (!asset) return null;
      const dataUri = `data:${asset.mimeType};base64,${asset.dataBase64}`;
      assetDataUriCache.set(uri, dataUri);
      return dataUri;
    } catch {
      return null;
    }
  };

  const searchPersonal = (query: string): PersonalNote[] => {
    const q = query.trim().toLowerCase();
    if (!q) return [...notes()];
    return notes().filter(
      (note) =>
        note.title.toLowerCase().includes(q) ||
        note.tags.some((t) => t.toLowerCase().includes(q)) ||
        (note.content?.toLowerCase().includes(q) ?? false),
    );
  };

  const nextDraftVersion = (): number => {
    bucket.draftVersionCounter += 1;
    return bucket.draftVersionCounter;
  };

  const getPendingDraft = (key: string): PendingNoteDraft | undefined =>
    bucket.pendingDrafts.get(key);

  const putPendingDraft = (key: string, draft: PendingNoteDraft) => {
    const floor = bucket.discardedThrough.get(key) ?? 0;
    if (draft.version <= floor) return;
    const existing = bucket.pendingDrafts.get(key);
    if (!existing || existing.version <= draft.version) {
      bucket.pendingDrafts.set(key, draft);
    }
  };

  const clearPendingDraft = (key: string, upToVersion?: number) => {
    const floor = upToVersion ?? nextDraftVersion();
    const prevFloor = bucket.discardedThrough.get(key) ?? 0;
    if (floor > prevFloor) bucket.discardedThrough.set(key, floor);
    const existing = bucket.pendingDrafts.get(key);
    if (existing && (upToVersion === undefined || existing.version <= upToVersion)) {
      bucket.pendingDrafts.delete(key);
    }
  };

  const getRememberedTabDoc = (tabKey: string) => bucket.rememberedTabDocs.get(tabKey);
  const setRememberedTabDoc = (
    tabKey: string,
    entry: { readonly params: unknown; readonly doc: unknown },
  ) => {
    bucket.rememberedTabDocs.set(tabKey, entry);
  };
  const deleteRememberedTabDoc = (tabKey: string) => {
    bucket.rememberedTabDocs.delete(tabKey);
  };

  return {
    notes,
    loaded,
    ready,
    refresh,
    onWatch,
    readNote,
    createNote,
    editNote,
    setNoteStatus,
    deleteNote,
    storeAsset,
    importAsset,
    resolveAssetPlaybackUrl,
    resolveAssetDataUri,
    searchPersonal,
    nextDraftVersion,
    getPendingDraft,
    putPendingDraft,
    clearPendingDraft,
    getRememberedTabDoc,
    setRememberedTabDoc,
    deleteRememberedTabDoc,
  };
}

export type PersonalNotesStore = ReturnType<typeof createPersonalNotesStore>;

export interface WorkspaceMarkdownFile {
  path: WorkspacePath;
  label: string;
  title: string;
  meta: NoteFrontmatterMeta;
  links: string[];
}

const MD_EXT_RE = /\.(md|markdown|mdx)$/i;
const WORKSPACE_CACHE_TTL_MS = 15_000;

interface WorkspaceCacheEntry {
  fetchedAt: number;
  files: WorkspaceMarkdownFile[];
  inflight?: Promise<WorkspaceMarkdownFile[]>;
}

const workspaceMarkdownCache = new Map<string, WorkspaceCacheEntry>();

export function invalidateWorkspaceMarkdownCache(sessionId?: string | null) {
  if (sessionId) workspaceMarkdownCache.delete(sessionId);
  else workspaceMarkdownCache.clear();
}

async function listDirectoryOnce(
  host: Host,
  sessionId: string,
  directory: WorkspacePath | null,
): Promise<AgentFileEntry[]> {
  let sub: Awaited<ReturnType<typeof host.subscribe>> | null = null;
  try {
    sub = await host.subscribe('agent', 'fileCandidates', {
      target: { kind: 'session', sessionId },
      directory,
      query: '',
    });
    const next = await sub.next();
    return ((next?.entries ?? []) as AgentFileEntry[]) || [];
  } catch {
    return [];
  } finally {
    void sub?.close().catch(() => undefined);
  }
}

async function scanWorkspaceMarkdownFiles(
  host: Host,
  sessionId: string,
): Promise<WorkspaceMarkdownFile[]> {
  const seen = new Map<string, WorkspacePath>();
  const rootEntries = await listDirectoryOnce(host, sessionId, null);
  const dirsToScan: WorkspacePath[] = [];
  for (const entry of rootEntries) {
    const label = host.pathLabel(entry.path);
    if (entry.kind === 'file' && MD_EXT_RE.test(label)) {
      seen.set(label, entry.path);
    } else if (
      entry.kind === 'directory' &&
      !label.startsWith('.') &&
      label !== 'node_modules' &&
      label !== 'target'
    ) {
      dirsToScan.push(entry.path);
    } else if (entry.kind === 'directory' && label === '.maka') {
      dirsToScan.push(entry.path);
    }
  }

  const nestedBatches = await Promise.all(
    dirsToScan.slice(0, 10).map((dir) => listDirectoryOnce(host, sessionId, dir)),
  );
  for (const entries of nestedBatches) {
    for (const entry of entries) {
      const label = host.pathLabel(entry.path);
      if (entry.kind === 'file' && MD_EXT_RE.test(label)) {
        seen.set(label, entry.path);
      }
    }
  }

  const results: WorkspaceMarkdownFile[] = [];
  const entriesList = [...seen.entries()].slice(0, 30);

  await Promise.all(
    entriesList.map(async ([label, path]) => {
      let title = label.split('/').at(-1) || label;
      let meta: NoteFrontmatterMeta = { status: 'todo', tags: [] };
      let links: string[] = [];
      try {
        const sub = await host.readFile({ sessionId, path });
        try {
          const view = await sub.readFile();
          if (view.kind === 'text') {
            const raw = view.rows.originalText();
            title = extractDocumentTitle(raw, title);
            meta = parseFrontmatterMeta(raw);
            links = extractWikiLinks(raw);
          }
        } finally {
          await sub.close().catch(() => undefined);
        }
      } catch {
        // Keep filename fallback if unreadable.
      }
      results.push({ path, label, title, meta, links });
    }),
  );

  return results.sort((a, b) => a.label.localeCompare(b.label));
}

/**
 * Session-cached workspace Markdown index (15s TTL + in-flight deduplication).
 * Filtering by query happens locally in 0ms instead of rescanning disk on every keystroke.
 */
export async function listWorkspaceMarkdownFiles(
  host: Host,
  sessionId: string,
  query = '',
  options?: { force?: boolean },
): Promise<WorkspaceMarkdownFile[]> {
  const now = Date.now();
  let entry = workspaceMarkdownCache.get(sessionId);
  let files: WorkspaceMarkdownFile[];

  if (
    entry &&
    !options?.force &&
    now - entry.fetchedAt < WORKSPACE_CACHE_TTL_MS &&
    !entry.inflight
  ) {
    files = entry.files;
  } else if (entry?.inflight && !options?.force) {
    files = await entry.inflight;
  } else {
    const inflight = scanWorkspaceMarkdownFiles(host, sessionId);
    entry = { fetchedAt: now, files: entry?.files ?? [], inflight };
    workspaceMarkdownCache.set(sessionId, entry);
    try {
      files = await inflight;
      workspaceMarkdownCache.set(sessionId, { fetchedAt: Date.now(), files });
    } catch {
      workspaceMarkdownCache.delete(sessionId);
      files = [];
    }
  }

  const q = query.trim().toLowerCase();
  if (!q) return files;
  return files.filter(
    (f) =>
      f.title.toLowerCase().includes(q) ||
      f.label.toLowerCase().includes(q) ||
      f.meta.tags.some((t) => t.toLowerCase().includes(q)),
  );
}
