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
export type NotesListAssetsOutput = ServiceMethods['notes']['listAssets']['output'];
export type NoteAssetInfo = NotesListAssetsOutput['assets'][number];
type NotesDeleteAssetsOutput = ServiceMethods['notes']['deleteAssets']['output'];
type NotesWatchEvent = ServiceMethods['notes']['watch']['output'];
import type { Host } from '../../../../products/maka/workbench/app/host';
import { settingsValue } from '../../../../products/maka/workbench/app/settingsOperations';
import {
  extractDocumentTitle,
  extractFrontmatterStatus,
  extractWikiLinks,
  parseFrontmatterMeta,
  type NoteFrontmatterMeta,
} from './markdownCodec';
import { normalizeNoteStatus } from './noteFilters.ts';
import { createDraftVault, type DraftVault } from './noteSession.ts';

export interface PersonalNote {
  id: string;
  title: string;
  uri: string;
  status?: string;
  hasExplicitStatus?: boolean;
  priority?: string;
  tags: string[];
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
  links: string[];
  personalId?: string;
  workspacePath?: WorkspacePath;
  workspaceLabel?: string;
}

interface CachedFrontmatterMeta {
  readonly revision: string;
  readonly status: string | null;
  readonly hasExplicitStatus: boolean;
  readonly priority?: string;
  readonly tags: readonly string[];
}

function parseCachedFrontmatterMeta(revision: string, content: string): CachedFrontmatterMeta {
  const meta = parseFrontmatterMeta(content);
  const rawStatus = extractFrontmatterStatus(content);
  const normalizedStatus = normalizeNoteStatus(rawStatus);
  return {
    revision,
    status: normalizedStatus,
    hasExplicitStatus: normalizedStatus !== null,
    ...(meta.priority ? { priority: meta.priority } : {}),
    tags: meta.tags,
  };
}

function summaryToPersonal(
  s: NoteSummary,
  cachedContent?: string,
  cachedMeta?: CachedFrontmatterMeta,
): PersonalNote {
  if (cachedContent !== undefined) {
    const parsed = parseCachedFrontmatterMeta(s.revision, cachedContent);
    return {
      id: s.id,
      title: s.title,
      uri: s.uri,
      ...(parsed.status ? { status: parsed.status } : {}),
      hasExplicitStatus: parsed.hasExplicitStatus,
      ...(parsed.priority
        ? { priority: parsed.priority }
        : s.priority
          ? { priority: s.priority }
          : {}),
      tags: parsed.tags.length > 0 ? [...parsed.tags] : [...s.tags],
      links: [...s.links],
      revision: s.revision,
      updatedAt: s.updatedAt,
      content: cachedContent,
    };
  }
  if (cachedMeta !== undefined) {
    return {
      id: s.id,
      title: s.title,
      uri: s.uri,
      ...(cachedMeta.status ? { status: cachedMeta.status } : {}),
      hasExplicitStatus: cachedMeta.hasExplicitStatus,
      ...(cachedMeta.priority
        ? { priority: cachedMeta.priority }
        : s.priority
          ? { priority: s.priority }
          : {}),
      tags: cachedMeta.tags.length > 0 ? [...cachedMeta.tags] : [...s.tags],
      links: [...s.links],
      revision: s.revision,
      updatedAt: s.updatedAt,
    };
  }
  const normalizedSummaryStatus = normalizeNoteStatus(s.status);
  return {
    id: s.id,
    title: s.title,
    uri: s.uri,
    ...(normalizedSummaryStatus && normalizedSummaryStatus !== 'todo'
      ? { status: normalizedSummaryStatus, hasExplicitStatus: true }
      : {}),
    ...(s.priority ? { priority: s.priority } : {}),
    tags: [...s.tags],
    links: [...s.links],
    revision: s.revision,
    updatedAt: s.updatedAt,
  };
}

function docToPersonal(doc: NoteDocument): PersonalNote {
  const meta = parseFrontmatterMeta(doc.content);
  const rawStatus = extractFrontmatterStatus(doc.content);
  const normalizedStatus = normalizeNoteStatus(rawStatus);
  return {
    id: doc.id,
    title: doc.title,
    uri: doc.uri,
    ...(normalizedStatus ? { status: normalizedStatus } : {}),
    hasExplicitStatus: normalizedStatus !== null,
    ...(meta.priority ? { priority: meta.priority } : {}),
    tags: meta.tags,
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
 * NoteSearch/NoteRead/NotePatch and synced live via `watch`.
 */
export const VIDEO_ASSET_EXT_RE = /\.(mp4|m4v|mov|webm|mkv|ogv)(\?.*)?$/i;

export function formatNoteUri(id: string): string {
  const encoded = id
    .replace(/%/g, '%25')
    .replace(/#/g, '%23')
    .replace(/\?/g, '%3F')
    .replace(/\(/g, '%28')
    .replace(/\)/g, '%29')
    .replace(/\s/g, (ch) => encodeURIComponent(ch));
  return `note://${encoded}`;
}

export function parseNoteUri(uri: string): string {
  if (!uri.startsWith('note://')) return '';
  const body = uri.slice('note://'.length).split('#')[0]?.split('?')[0] ?? '';
  try {
    return decodeURIComponent(body);
  } catch {
    return body;
  }
}

// Keyed by authoritative Host rootId so drafts & remembered tabs survive Root switches
// on Web while remaining strictly isolated across distinct Roots.
const draftVaultsByRoot = new Map<string, DraftVault>();

export function createPersonalNotesStore(host: Host) {
  const notes = signal<readonly PersonalNote[]>([]);
  const folders = signal<readonly string[]>([]);
  const loaded = signal(false);
  const contentCache = new Map<string, { revision: string; content: string }>();
  const frontmatterCache = new Map<string, CachedFrontmatterMeta>();
  const inflightHydrations = new Map<string, string>();
  const FRONTMATTER_HYDRATE_CONCURRENCY = 4;
  const FRONTMATTER_HYDRATE_LINE_LIMIT = 40;
  const FRONTMATTER_HYDRATE_MAX_PER_PASS = 200;
  const assetDataUriCache = new Map<string, string>();
  const assetPlaybackUrlCache = new Map<string, string>();
  let activeVault: DraftVault = createDraftVault();
  let boundRootId: string | null = null;
  const watchers = new Set<(event: NotesWatchEvent) => void>();
  let watchSub: Awaited<ReturnType<Host['subscribe']>> | null = null;
  let watchStarted = false;

  const bindRootBucket = (rootId: string | null | undefined) => {
    if (!rootId || rootId === '__web__' || rootId === boundRootId) return;
    let target = draftVaultsByRoot.get(rootId);
    if (!target) {
      target = createDraftVault();
      draftVaultsByRoot.set(rootId, target);
    }
    if (boundRootId === null) activeVault.mergeInto(target);
    activeVault = target;
    boundRootId = rootId;
  };

  bindRootBucket(host.rootId);

  const scheduleFrontmatterHydration = (summaries: readonly NoteSummary[]) => {
    const pending: NoteSummary[] = [];
    for (const s of summaries) {
      if (pending.length >= FRONTMATTER_HYDRATE_MAX_PER_PASS) break;
      const contentHit = contentCache.get(s.id);
      if (contentHit && contentHit.revision === s.revision) continue;
      const fmHit = frontmatterCache.get(s.id);
      if (fmHit && fmHit.revision === s.revision) continue;
      if (inflightHydrations.get(s.id) === s.revision) continue;
      inflightHydrations.set(s.id, s.revision);
      pending.push(s);
    }
    if (pending.length === 0) return;

    void (async () => {
      let cursor = 0;
      const hydrated = new Map<string, CachedFrontmatterMeta>();
      const worker = async () => {
        while (cursor < pending.length) {
          const item = pending[cursor++]!;
          try {
            const res = await host.query('notes', 'read', {
              id: item.id,
              startLine: 1,
              endLine: FRONTMATTER_HYDRATE_LINE_LIMIT,
            });
            const doc = res?.note;
            if (doc && doc.id === item.id) {
              const parsed = parseCachedFrontmatterMeta(doc.revision, doc.content);
              frontmatterCache.set(doc.id, parsed);
              hydrated.set(doc.id, parsed);
            }
          } catch {
            // Keep existing summary fallback if an individual header read fails.
          } finally {
            if (inflightHydrations.get(item.id) === item.revision) {
              inflightHydrations.delete(item.id);
            }
          }
        }
      };
      await Promise.all(
        Array.from({ length: Math.min(FRONTMATTER_HYDRATE_CONCURRENCY, pending.length) }, () =>
          worker(),
        ),
      );
      if (hydrated.size === 0) return;
      let changed = false;
      const next = notes().map((note) => {
        const meta = hydrated.get(note.id);
        if (!meta || meta.revision !== note.revision) return note;
        const nextStatus = meta.status ?? undefined;
        const nextPriority = meta.priority ?? note.priority;
        if (
          note.status === nextStatus &&
          note.hasExplicitStatus === meta.hasExplicitStatus &&
          note.priority === nextPriority
        ) {
          return note;
        }
        changed = true;
        return {
          ...note,
          ...(nextStatus ? { status: nextStatus } : { status: undefined }),
          hasExplicitStatus: meta.hasExplicitStatus,
          ...(nextPriority ? { priority: nextPriority } : {}),
        };
      });
      if (changed) notes.set(next);
    })();
  };

  const refresh = async (): Promise<readonly PersonalNote[]> => {
    try {
      const res = await host.query('notes', 'list', {});
      bindRootBucket(res?.rootId);
      const rawSummaries = res?.notes ?? [];
      const list = rawSummaries.map((s) => {
        const cached = contentCache.get(s.id);
        const fmCached = frontmatterCache.get(s.id);
        return summaryToPersonal(
          s,
          cached && cached.revision === s.revision ? cached.content : undefined,
          fmCached && fmCached.revision === s.revision ? fmCached : undefined,
        );
      });
      notes.set(list);
      folders.set([...(res?.folders ?? [])].sort());
      loaded.set(true);
      scheduleFrontmatterHydration(rawSummaries);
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
            frontmatterCache.delete(event.id);
          } else if (event.kind === 'moved') {
            activeVault.migratePersonalId(event.fromId, event.toId);
            const prev = contentCache.get(event.fromId);
            contentCache.delete(event.fromId);
            if (prev && prev.revision === event.revision) {
              contentCache.set(event.toId, prev);
            } else {
              contentCache.delete(event.toId);
            }
            const prevFm = frontmatterCache.get(event.fromId);
            frontmatterCache.delete(event.fromId);
            if (prevFm && prevFm.revision === event.revision) {
              frontmatterCache.set(event.toId, prevFm);
            } else {
              frontmatterCache.delete(event.toId);
            }
          } else if (event.kind === 'folder_moved') {
            for (const moved of event.movedNotes) {
              activeVault.migratePersonalId(moved.fromId, moved.toId);
              const prev = contentCache.get(moved.fromId);
              contentCache.delete(moved.fromId);
              if (prev && prev.revision === moved.revision) {
                contentCache.set(moved.toId, prev);
              } else {
                contentCache.delete(moved.toId);
              }
              const prevFm = frontmatterCache.get(moved.fromId);
              frontmatterCache.delete(moved.fromId);
              if (prevFm && prevFm.revision === moved.revision) {
                frontmatterCache.set(moved.toId, prevFm);
              } else {
                frontmatterCache.delete(moved.toId);
              }
            }
          } else if (event.kind === 'changed') {
            const cached = contentCache.get(event.id);
            if (cached && cached.revision !== event.revision) {
              contentCache.delete(event.id);
            }
            const cachedFm = frontmatterCache.get(event.id);
            if (cachedFm && cachedFm.revision !== event.revision) {
              frontmatterCache.delete(event.id);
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
      frontmatterCache.set(doc.id, parseCachedFrontmatterMeta(doc.revision, doc.content));
      const mapped = docToPersonal(doc);
      notes.set(
        [mapped, ...notes().filter((n) => n.id !== doc.id)].sort(
          (a, b) => b.updatedAt - a.updatedAt,
        ),
      );
    }
    return doc;
  };

  const createNote = async (
    title = 'Untitled',
    content?: string,
    folder?: string,
  ): Promise<PersonalNote> => {
    const cleanFolder = folder?.trim().replace(/^\/+|\/+$/g, '');
    const id = cleanFolder
      ? `${cleanFolder}/n-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`
      : undefined;
    const attempt = await host.mutation('notes', 'create', {
      ...(id ? { id } : {}),
      title,
      ...(content !== undefined ? { content } : {}),
    });
    const out = unwrapMutationReply<{ note: NoteDocument }>(attempt);
    if (!out?.note) throw new Error('Unable to create note on Host.');
    const doc = out.note;
    contentCache.set(doc.id, { revision: doc.revision, content: doc.content });
    frontmatterCache.set(doc.id, parseCachedFrontmatterMeta(doc.revision, doc.content));
    const created = docToPersonal(doc);
    notes.set([created, ...notes().filter((n) => n.id !== doc.id)]);
    if (cleanFolder && !folders().includes(cleanFolder)) {
      folders.set([...folders(), cleanFolder].sort());
    }
    return created;
  };

  const createFolder = async (path: string): Promise<string> => {
    const attempt = await host.mutation('notes', 'createFolder', { path });
    const out = unwrapMutationReply<ServiceMethods['notes']['createFolder']['output']>(attempt);
    if (!out?.path) throw new Error('Unable to create note folder on Host.');
    const next = new Set(folders());
    const parts = out.path.split('/');
    for (let i = 1; i <= parts.length; i += 1) {
      next.add(parts.slice(0, i).join('/'));
    }
    folders.set([...next].sort());
    return out.path;
  };

  const deleteFolder = async (path: string): Promise<boolean> => {
    const attempt = await host.mutation('notes', 'deleteFolder', { path });
    const out = unwrapMutationReply<ServiceMethods['notes']['deleteFolder']['output']>(attempt);
    if (out?.deleted) {
      folders.set(folders().filter((f) => f !== path));
      return true;
    }
    return false;
  };

  const moveFolder = async (
    path: string,
    targetPath: string,
  ): Promise<ServiceMethods['notes']['moveFolder']['output']> => {
    const attempt = await host.mutation('notes', 'moveFolder', { path, targetPath });
    const out = unwrapMutationReply<ServiceMethods['notes']['moveFolder']['output']>(attempt);
    if (!out?.path) throw new Error('Unable to move note folder on Host.');
    for (const item of out.movedNotes) {
      const cached = contentCache.get(item.fromId);
      contentCache.delete(item.fromId);
      if (cached) contentCache.set(item.toId, cached);
      const cachedFm = frontmatterCache.get(item.fromId);
      frontmatterCache.delete(item.fromId);
      if (cachedFm) frontmatterCache.set(item.toId, cachedFm);
    }
    await refresh();
    return out;
  };

  const moveNote = async (id: string, targetId: string): Promise<PersonalNote> => {
    const attempt = await host.mutation('notes', 'moveNote', { id, targetId });
    const out = unwrapMutationReply<ServiceMethods['notes']['moveNote']['output']>(attempt);
    if (!out?.note) throw new Error('Unable to move note on Host.');
    contentCache.delete(id);
    frontmatterCache.delete(id);
    contentCache.set(out.note.id, { revision: out.note.revision, content: out.note.content });
    frontmatterCache.set(
      out.note.id,
      parseCachedFrontmatterMeta(out.note.revision, out.note.content),
    );
    const moved = docToPersonal(out.note);
    notes.set([moved, ...notes().filter((n) => n.id !== id && n.id !== moved.id)]);
    void refresh();
    return moved;
  };

  const editNote = async (
    id: string,
    content: string,
    expectedRevision?: string,
  ): Promise<NotesEditOutput> => {
    const attempt = await host.mutation('notes', 'edit', {
      id,
      content,
      ...(expectedRevision ? { expectedRevision } : {}),
    });
    const out = unwrapMutationReply<NotesEditOutput>(attempt);
    if (!out) throw new Error('Unable to save note on Host.');
    if (out.kind === 'updated') {
      contentCache.set(out.note.id, { revision: out.note.revision, content: out.note.content });
      frontmatterCache.set(
        out.note.id,
        parseCachedFrontmatterMeta(out.note.revision, out.note.content),
      );
      const updated = docToPersonal(out.note);
      notes.set([updated, ...notes().filter((n) => n.id !== out.note.id)]);
    }
    return out;
  };

  const deleteNote = async (id: string): Promise<void> => {
    const attempt = await host.mutation('notes', 'delete', { id });
    const out = unwrapMutationReply<{ deleted?: boolean }>(attempt);
    if (!out) throw new Error('Unable to delete note on Host.');
    contentCache.delete(id);
    frontmatterCache.delete(id);
    notes.set(notes().filter((n) => n.id !== id));
  };

  const SINGLE_SHOT_UPLOAD_LIMIT = 4 * 1024 * 1024;
  const STREAM_UPLOAD_CHUNK_BYTES = 2 * 1024 * 1024;

  const bytesToBase64 = (bytes: Uint8Array): string => {
    let binary = '';
    const slice = 0x8000;
    for (let i = 0; i < bytes.length; i += slice) {
      binary += String.fromCharCode(...bytes.subarray(i, i + slice));
    }
    return btoa(binary);
  };

  const base64ToBytes = (b64: string): Uint8Array => {
    const binary = atob(b64);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
    return bytes;
  };

  const storeAsset = async (
    mimeType: string,
    dataBase64: string,
    filename?: string,
  ): Promise<NotesStoreAssetOutput> => {
    const attempt = await host.mutation('notes', 'storeAsset', {
      mimeType,
      dataBase64,
      ...(filename ? { filename } : {}),
    });
    const out = unwrapMutationReply<NotesStoreAssetOutput>(attempt);
    if (!out) throw new Error('Unable to store note asset on Host.');
    if (!VIDEO_ASSET_EXT_RE.test(out.uri)) {
      assetDataUriCache.set(out.uri, `data:${out.mimeType};base64,${dataBase64}`);
    }
    if (host.localFolderPicker && !host.wslDistro && out.playbackUrl) {
      assetPlaybackUrlCache.set(out.uri, out.playbackUrl);
    }
    return out;
  };

  /**
   * Persist binary media to the connected Host (local or remote).
   * Small payloads use a single RPC; anything > 4 MiB streams in bounded 2 MiB chunks
   * with no artificial file-size ceiling.
   */
  const storeAssetBytes = async (
    mimeType: string,
    bytes: Uint8Array,
    filename?: string,
  ): Promise<NotesStoreAssetOutput> => {
    if (bytes.byteLength <= SINGLE_SHOT_UPLOAD_LIMIT) {
      return storeAsset(mimeType, bytesToBase64(bytes), filename);
    }
    const began = unwrapMutationReply<ServiceMethods['notes']['beginAssetUpload']['output']>(
      await host.mutation('notes', 'beginAssetUpload', {
        mimeType,
        ...(filename ? { filename } : {}),
      }),
    );
    if (!began?.uploadId) throw new Error('Unable to start streaming note asset upload.');
    const chunkBytes = Math.max(
      64 * 1024,
      Math.min(STREAM_UPLOAD_CHUNK_BYTES, began.maxChunkBytes || STREAM_UPLOAD_CHUNK_BYTES),
    );
    try {
      let offset = 0;
      while (offset < bytes.byteLength) {
        const slice = bytes.subarray(offset, Math.min(bytes.byteLength, offset + chunkBytes));
        unwrapMutationReply(
          await host.mutation('notes', 'appendAssetChunk', {
            uploadId: began.uploadId,
            offset,
            dataBase64: bytesToBase64(slice),
          }),
        );
        offset += slice.byteLength;
      }
      const out = unwrapMutationReply<NotesStoreAssetOutput>(
        await host.mutation('notes', 'finishAssetUpload', {
          uploadId: began.uploadId,
        }),
      );
      if (!out?.uri) throw new Error('Unable to finish note asset upload.');
      if (host.localFolderPicker && !host.wslDistro && out.playbackUrl) {
        assetPlaybackUrlCache.set(out.uri, out.playbackUrl);
      }
      return out;
    } catch (reason) {
      void host
        .mutation('notes', 'abortAssetUpload', { uploadId: began.uploadId })
        .catch(() => undefined);
      throw reason;
    }
  };

  const importAsset = async (path: string): Promise<NotesStoreAssetOutput> => {
    const attempt = await host.mutation('notes', 'importAsset', { path });
    const out = unwrapMutationReply<NotesStoreAssetOutput>(attempt);
    if (!out?.uri) throw new Error('Unable to import dropped media asset into Host.');
    if (host.localFolderPicker && !host.wslDistro && out.playbackUrl) {
      assetPlaybackUrlCache.set(out.uri, out.playbackUrl);
    }
    return out;
  };

  /**
   * Import a local filesystem path/URI on both local and remote Hosts:
   * - Local Host: zero-copy Host-local streaming via `importAsset`.
   * - Remote Desktop Host: streams raw binary chunks out-of-band from the client machine.
   */
  const importLocalAsset = async (path: string): Promise<NotesStoreAssetOutput> => {
    if (host.localFolderPicker && !host.wslDistro) {
      return importAsset(path);
    }
    if (host.uploadLocalNoteAsset) {
      const out = await host.uploadLocalNoteAsset(path);
      if (out?.uri && out.playbackUrl) {
        assetPlaybackUrlCache.set(out.uri, out.playbackUrl);
      }
      return out;
    }
    throw new Error('Local file drops are not supported in this environment.');
  };

  const downloadAssetBlobUrl = async (id: string): Promise<string | null> => {
    if (
      typeof URL === 'undefined' ||
      typeof URL.createObjectURL !== 'function' ||
      typeof Blob === 'undefined' ||
      typeof atob !== 'function'
    ) {
      return null;
    }
    try {
      const parts: ArrayBuffer[] = [];
      let mimeType = 'application/octet-stream';
      let offset = 0;
      while (true) {
        const chunk = await host.query('notes', 'readAssetChunk', {
          id,
          offset,
          length: STREAM_UPLOAD_CHUNK_BYTES,
        });
        mimeType = chunk.mimeType || mimeType;
        if (chunk.dataBase64) {
          const bytes = base64ToBytes(chunk.dataBase64);
          const copy = new ArrayBuffer(bytes.byteLength);
          new Uint8Array(copy).set(bytes);
          parts.push(copy);
          offset += bytes.byteLength;
        }
        if (chunk.eof || !chunk.dataBase64) break;
      }
      return URL.createObjectURL(new Blob(parts, { type: mimeType }));
    } catch {
      return null;
    }
  };

  const resolveAssetPlaybackUrl = async (uri: string): Promise<string | null> => {
    if (!uri.startsWith('note-asset://')) return uri;
    const cached = assetPlaybackUrlCache.get(uri);
    if (cached) return cached;
    const id = uri.slice('note-asset://'.length);
    try {
      if (host.localFolderPicker && !host.wslDistro) {
        const res = await host.query('notes', 'resolveAsset', { id });
        const url = res?.asset?.playbackUrl;
        if (url) {
          assetPlaybackUrlCache.set(uri, url);
          return url;
        }
      }
      if (host.materializeNoteAsset) {
        const url = await host.materializeNoteAsset(id);
        if (url) {
          assetPlaybackUrlCache.set(uri, url);
          return url;
        }
      }
      return await downloadAssetBlobUrl(id);
    } catch {
      return null;
    }
  };

  const listAssets = async (): Promise<NotesListAssetsOutput> => {
    return host.query('notes', 'listAssets', {});
  };

  const deleteAssets = async (options: {
    ids?: string[];
    unreferencedOnly?: boolean;
  }): Promise<NotesDeleteAssetsOutput> => {
    const attempt = await host.mutation('notes', 'deleteAssets', {
      ids: options.ids ?? [],
      unreferencedOnly: options.unreferencedOnly ?? false,
    });
    const out = unwrapMutationReply<NotesDeleteAssetsOutput>(attempt);
    if (!out) throw new Error('Unable to delete note assets on Host.');
    for (const id of out.deletedIds) {
      const uri = `note-asset://${id}`;
      assetDataUriCache.delete(uri);
      assetPlaybackUrlCache.delete(uri);
    }
    return out;
  };

  const readAssetAsDataUri = async (uri: string): Promise<string> => {
    if (!uri.startsWith('note-asset://')) return uri;
    const cached = assetDataUriCache.get(uri);
    if (cached && cached.startsWith('data:')) return cached;
    const id = uri.slice('note-asset://'.length);
    try {
      const res = await host.query('notes', 'readAsset', { id });
      const asset = res?.asset;
      if (asset) {
        const dataUri = `data:${asset.mimeType};base64,${asset.dataBase64}`;
        assetDataUriCache.set(uri, dataUri);
        return dataUri;
      }
      throw new Error(`Missing note attachment: ${id}`);
    } catch (reason) {
      if (reason instanceof Error && reason.message.startsWith('Missing note attachment:')) {
        throw reason;
      }
      // Stream large (> 10 MiB) assets via readAssetChunk so exports never drop images.
      const parts: Uint8Array[] = [];
      let totalBytes = 0;
      let mimeType = 'application/octet-stream';
      let offset = 0;
      while (true) {
        const chunk = await host.query('notes', 'readAssetChunk', {
          id,
          offset,
          length: STREAM_UPLOAD_CHUNK_BYTES,
        });
        mimeType = chunk.mimeType || mimeType;
        if (chunk.dataBase64) {
          const bytes = base64ToBytes(chunk.dataBase64);
          parts.push(bytes);
          totalBytes += bytes.byteLength;
          offset += bytes.byteLength;
        }
        if (chunk.eof || !chunk.dataBase64) break;
      }
      if (totalBytes === 0) {
        throw new Error(`Unable to read note attachment: ${id}`);
      }
      const merged = new Uint8Array(totalBytes);
      let pos = 0;
      for (const part of parts) {
        merged.set(part, pos);
        pos += part.byteLength;
      }
      return `data:${mimeType};base64,${bytesToBase64(merged)}`;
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
      if (asset) {
        const dataUri = `data:${asset.mimeType};base64,${asset.dataBase64}`;
        assetDataUriCache.set(uri, dataUri);
        return dataUri;
      }
      return null;
    } catch {
      // Large images (> 10 MiB) stream cleanly via native cache or chunked Blob URL.
      if (host.materializeNoteAsset) {
        try {
          const url = await host.materializeNoteAsset(id);
          if (url) {
            assetDataUriCache.set(uri, url);
            return url;
          }
        } catch {
          return null;
        }
      }
      return downloadAssetBlobUrl(id);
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

  const vault = (): DraftVault => activeVault;

  return {
    notes,
    folders,
    loaded,
    ready,
    refresh,
    onWatch,
    readNote,
    createNote,
    createFolder,
    deleteFolder,
    moveFolder,
    moveNote,
    editNote,
    deleteNote,
    storeAsset,
    storeAssetBytes,
    importAsset,
    importLocalAsset,
    listAssets,
    deleteAssets,
    resolveAssetPlaybackUrl,
    readAssetAsDataUri,
    resolveAssetDataUri,
    searchPersonal,
    vault,
  };
}

export type PersonalNotesStore = ReturnType<typeof createPersonalNotesStore>;

export interface WorkspaceMarkdownFile {
  path: WorkspacePath;
  label: string;
  title: string;
  meta: NoteFrontmatterMeta;
  rawStatus?: string | null;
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

function titleFromMarkdownPath(label: string): string {
  const filename = label.split(/[\\/]/).at(-1) || label;
  return filename.replace(MD_EXT_RE, '') || filename;
}

/**
 * Stream the entire workspace's Markdown files via `agent.fileCandidates`
 * (which already respects `.gitignore` and streams every batch without capping
 * directory depth or file count). Titles derive instantaneously from filenames
 * so large monorepos index in milliseconds without opening every file.
 */
const SKIPPED_WORKSPACE_DIRS = new Set(['.git']);
const WORKSPACE_WALK_CONCURRENCY = 6;
const WORKSPACE_META_CONCURRENCY = 8;

async function listDirectoryAll(
  host: Host,
  sessionId: string,
  directory: WorkspacePath | null,
): Promise<AgentFileEntry[]> {
  const out: AgentFileEntry[] = [];
  const sub = await host.subscribe('agent', 'fileCandidates', {
    target: { kind: 'session', sessionId },
    directory,
    query: '',
  });
  try {
    while (true) {
      const batch = await sub.next();
      if (!batch) break;
      const entries = (batch.entries ?? []) as AgentFileEntry[];
      for (const entry of entries) out.push(entry);
    }
  } finally {
    void sub.close().catch(() => undefined);
  }
  return out;
}

function shouldDescendWorkspaceDir(label: string): boolean {
  const leaf = label.split(/[\\/]/).at(-1) ?? label;
  if (!leaf) return false;
  // Defer gitignore/exclusion filtering to Host's fileCandidates stream; only guard .git.
  return !SKIPPED_WORKSPACE_DIRS.has(leaf);
}

async function scanWorkspaceMarkdownFiles(
  host: Host,
  sessionId: string,
): Promise<WorkspaceMarkdownFile[]> {
  const seenFiles = new Map<string, WorkspacePath>();
  const visitedDirs = new Set<string>(['']);
  const queue: (WorkspacePath | null)[] = [null];
  let queueIdx = 0;

  while (queueIdx < queue.length) {
    const wave = queue.slice(queueIdx, queueIdx + WORKSPACE_WALK_CONCURRENCY);
    queueIdx += wave.length;
    const batches = await Promise.all(wave.map((dir) => listDirectoryAll(host, sessionId, dir)));
    for (const entries of batches) {
      for (const entry of entries) {
        const label = host.pathLabel(entry.path);
        if (entry.kind === 'file') {
          if (MD_EXT_RE.test(label) && !seenFiles.has(label)) {
            seenFiles.set(label, entry.path);
          }
        } else if (
          entry.kind === 'directory' &&
          !visitedDirs.has(label) &&
          shouldDescendWorkspaceDir(label)
        ) {
          visitedDirs.add(label);
          queue.push(entry.path);
        }
      }
    }
  }

  const fileList = [...seenFiles.entries()];
  const results: WorkspaceMarkdownFile[] = new Array(fileList.length);
  let cursor = 0;
  const worker = async () => {
    while (cursor < fileList.length) {
      const i = cursor++;
      const [label, path] = fileList[i]!;
      let title = titleFromMarkdownPath(label);
      let meta: NoteFrontmatterMeta = { status: 'todo', tags: [] };
      let rawStatus: string | null = null;
      let links: string[] = [];
      try {
        const sub = await host.readFile({ sessionId, path });
        try {
          const view = await sub.readFile();
          if (view.kind === 'text') {
            const raw = view.rows.originalText();
            title = extractDocumentTitle(raw, title);
            meta = parseFrontmatterMeta(raw);
            rawStatus = normalizeNoteStatus(extractFrontmatterStatus(raw));
            links = extractWikiLinks(raw);
          }
        } finally {
          await sub.close().catch(() => undefined);
        }
      } catch {
        // Keep filename fallback if an individual file is unreadable.
      }
      results[i] = { path, label, title, meta, rawStatus, links };
    }
  };
  await Promise.all(
    Array.from({ length: Math.min(WORKSPACE_META_CONCURRENCY, fileList.length) }, () => worker()),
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
): Promise<WorkspaceMarkdownFile[]> {
  const now = Date.now();
  let entry = workspaceMarkdownCache.get(sessionId);
  let files: WorkspaceMarkdownFile[];

  if (entry && now - entry.fetchedAt < WORKSPACE_CACHE_TTL_MS && !entry.inflight) {
    files = entry.files;
  } else if (entry?.inflight) {
    files = await entry.inflight;
  } else {
    const inflight = scanWorkspaceMarkdownFiles(host, sessionId).then(
      (scanned) => {
        workspaceMarkdownCache.set(sessionId, { fetchedAt: Date.now(), files: scanned });
        return scanned;
      },
      (err) => {
        workspaceMarkdownCache.delete(sessionId);
        throw err;
      },
    );
    entry = { fetchedAt: now, files: entry?.files ?? [], inflight };
    workspaceMarkdownCache.set(sessionId, entry);
    files = await inflight;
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
