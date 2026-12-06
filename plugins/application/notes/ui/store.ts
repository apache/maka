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
  extractWikiLinks,
  parseFrontmatterMeta,
  type NoteFrontmatterMeta,
} from './markdownCodec';
import { createDraftVault, type DraftVault } from './noteSession.ts';

export interface PersonalNote {
  id: string;
  title: string;
  uri: string;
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

function summaryToPersonal(s: NoteSummary, cachedContent?: string): PersonalNote {
  return {
    id: s.id,
    title: s.title,
    uri: s.uri,
    tags: [...s.tags],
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
 * NoteList/NoteRead/NoteCreate/NoteEdit and synced live via `watch`.
 */
export const VIDEO_ASSET_EXT_RE = /\.(mp4|m4v|mov|webm|mkv|ogv)(\?.*)?$/i;

// Keyed by authoritative Host rootId so drafts & remembered tabs survive Root switches
// on Web while remaining strictly isolated across distinct Roots.
const draftVaultsByRoot = new Map<string, DraftVault>();

export function createPersonalNotesStore(host: Host) {
  const notes = signal<readonly PersonalNote[]>([]);
  const loaded = signal(false);
  const contentCache = new Map<string, { revision: string; content: string }>();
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

  const deleteNote = async (id: string): Promise<void> => {
    const attempt = await host.settingsMutation('notes', 'delete', { id });
    const out = unwrapMutationReply<{ deleted?: boolean }>(attempt);
    if (!out) throw new Error('Unable to delete note on Host.');
    contentCache.delete(id);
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
    if (host.localFolderPicker && out.playbackUrl) {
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
      await host.settingsMutation('notes', 'beginAssetUpload', {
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
          await host.settingsMutation('notes', 'appendAssetChunk', {
            uploadId: began.uploadId,
            offset,
            dataBase64: bytesToBase64(slice),
          }),
        );
        offset += slice.byteLength;
      }
      const out = unwrapMutationReply<NotesStoreAssetOutput>(
        await host.settingsMutation('notes', 'finishAssetUpload', {
          uploadId: began.uploadId,
        }),
      );
      if (!out?.uri) throw new Error('Unable to finish note asset upload.');
      if (host.localFolderPicker && out.playbackUrl) {
        assetPlaybackUrlCache.set(out.uri, out.playbackUrl);
      }
      return out;
    } catch (reason) {
      void host
        .settingsMutation('notes', 'abortAssetUpload', { uploadId: began.uploadId })
        .catch(() => undefined);
      throw reason;
    }
  };

  const importAsset = async (path: string): Promise<NotesStoreAssetOutput> => {
    const attempt = await host.settingsMutation('notes', 'importAsset', { path });
    const out = unwrapMutationReply<NotesStoreAssetOutput>(attempt);
    if (!out?.uri) throw new Error('Unable to import dropped media asset into Host.');
    if (host.localFolderPicker && out.playbackUrl) {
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
    if (host.localFolderPicker) {
      return importAsset(path);
    }
    if (host.uploadLocalNoteAsset) {
      return host.uploadLocalNoteAsset(path);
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
      if (host.localFolderPicker) {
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
    const attempt = await host.settingsMutation('notes', 'deleteAssets', {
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
    loaded,
    ready,
    refresh,
    onWatch,
    readNote,
    createNote,
    editNote,
    deleteNote,
    storeAsset,
    storeAssetBytes,
    importAsset,
    importLocalAsset,
    listAssets,
    deleteAssets,
    resolveAssetPlaybackUrl,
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
): Promise<WorkspaceMarkdownFile[]> {
  const now = Date.now();
  let entry = workspaceMarkdownCache.get(sessionId);
  let files: WorkspaceMarkdownFile[];

  if (entry && now - entry.fetchedAt < WORKSPACE_CACHE_TTL_MS && !entry.inflight) {
    files = entry.files;
  } else if (entry?.inflight) {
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
