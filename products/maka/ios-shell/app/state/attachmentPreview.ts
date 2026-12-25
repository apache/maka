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

/// <reference lib="es2024.arraybuffer" />

import { iosAttachments } from 'maka/host';
import { cleanup, effect, Image, signal, untracked, type Accessor } from 'nsh';
import type {
  AgentAttachmentImagePage,
  AgentAttachmentImageRead,
  AgentAttachmentImageSource,
} from '../../../../../packages/plugin-sdk/src/generated/runtime';
import { attachmentRange, hostQuery } from '../bridge';
import { isPreviewableImage, isVideo, type AttachmentInfo } from './attachments';
import type { ReplyArtifact } from './replyAttachment';
import { historyAddressKey } from './chat';

export type { AgentAttachmentImageSource } from '../../../../../packages/plugin-sdk/src/generated/runtime';

type Local = { location: { kind: 'local'; url: string } };
type WorkspaceFile = { kind: 'workspace'; path: string };
export type ReplyImageSource = ReplyArtifact | WorkspaceFile;
type PreviewSource = Exclude<AgentAttachmentImageSource, { kind: 'artifact' }> | ReplyImageSource;
type Page = Omit<AgentAttachmentImagePage, 'source'> & { source: PreviewSource };
type Remote = { location: { kind: 'remote'; source: PreviewSource } };
type Attachment = (Local | Remote) & { info: AttachmentInfo };
type Gallery = { items: readonly (Attachment | Unresolved)[]; index: number };
type Unresolved = {
  location: {
    kind: 'remote';
    source: ReplyImageSource;
  };
  info?: never;
};
type Preview = (Attachment | Unresolved) & {
  draftKey?: number;
  gallery?: Gallery;
  imageOnly?: true;
  messageItems?: readonly AttachmentInfo[];
  zoomSource?: string;
};
type PreviewState =
  | { kind: 'loading' | 'failed'; request: Preview }
  | { kind: 'file'; request: Preview & Attachment; path: string; version: string }
  | { kind: 'ready'; request: Preview & Attachment; url: string };

function isRemote(preview: Preview): preview is Preview & Remote {
  return preview.location.kind === 'remote';
}

const maxPreviewBytes = 32 * 1024 * 1024;
function pageLimit(source: PreviewSource, info?: AttachmentInfo) {
  return source.kind === 'workspace' || (info && !isPreviewableImage(info.mimeType))
    ? 256 * 1024
    : 32 * 1024;
}
const digestFormat = /^sha256:[a-f0-9]{64}$/;
const maxCacheBytes = 48 * 1024 * 1024;
const maxCacheEntries = 24;

function sourceKey(source: PreviewSource, fenced = true) {
  switch (source.kind) {
    case 'workspace':
      return [source.kind, source.path];
    case 'uploaded':
    case 'artifact':
      return [source.kind, source.id];
    case 'room':
      return [source.kind, source.messageId, source.attachmentIndex];
    case 'room_avatar':
      return [source.kind, source.avatarId];
    case 'history':
      return [
        source.kind,
        ...(fenced ? [source.through] : []),
        historyAddressKey(source.position),
        source.attachmentIndex,
      ];
  }
}

export function replyGallery(
  sources: readonly ReplyImageSource[],
  selected: ReplyImageSource,
): Preview {
  const index = sources.findIndex((source) =>
    source.kind === 'workspace'
      ? selected.kind === 'workspace' && source.path === selected.path
      : selected.kind === 'artifact' &&
        source.id === selected.id &&
        source.sessionId === selected.sessionId,
  );
  const item = (source: ReplyImageSource): Unresolved => ({ location: { kind: 'remote', source } });
  const preview: Preview = { ...item(selected), imageOnly: true };
  if (index >= 0 && sources.length > 1) preview.gallery = { items: sources.map(item), index };
  return preview;
}

export function conversationImage(
  source: AgentAttachmentImageSource,
  rows: Iterable<{
    items: readonly AttachmentInfo[];
    source(index: number): AgentAttachmentImageSource;
  }>,
): Preview | undefined {
  const target = JSON.stringify(sourceKey(source));
  const items: Attachment[] = [];
  let index = -1;
  for (const row of rows) {
    row.items.forEach((info, attachmentIndex) => {
      if (!isPreviewableImage(info.mimeType)) return;
      const address = row.source(attachmentIndex);
      if (JSON.stringify(sourceKey(address)) === target) index = items.length;
      items.push({ info, location: { kind: 'remote', source: address } });
    });
  }
  if (index < 0) return;
  return { ...items[index], gallery: { items, index } };
}

const pageWindow = 4;

type Download = {
  data?: {
    digest: string;
    mimeType: string;
    bytes: Uint8Array<ArrayBuffer>;
    hash?: ReturnType<typeof crypto.createHash>;
  };
};

function releaseDownload(download: Download) {
  // A Host call may still be suspended. Detach its assembly buffer without
  // waiting for that call or for the collector.
  download.data?.bytes.buffer.transfer(0);
  download.data = undefined;
}

function decodePage(page: Page, source: string, offset: number, info: AttachmentInfo) {
  if (
    page.kind !== 'ready' ||
    JSON.stringify(sourceKey(page.source)) !== source ||
    page.offset !== offset ||
    !Number.isSafeInteger(page.totalBytes) ||
    page.totalBytes <= 0 ||
    page.totalBytes > maxPreviewBytes ||
    page.mimeType !== info.mimeType ||
    page.totalBytes !== info.bytes ||
    !digestFormat.test(page.digest) ||
    !page.data.length ||
    page.data.length > Math.ceil(pageLimit(page.source, info) / 3) * 4
  ) {
    throw new Error('Invalid attachment page');
  }
  const chunk = atob(page.data);
  if (
    !chunk.length ||
    chunk.length > pageLimit(page.source, info) ||
    chunk.length > page.totalBytes - offset
  ) {
    throw new Error('Invalid attachment chunk length');
  }
  return { page, chunk };
}

function acceptPage(
  download: Download,
  input: Page,
  source: string,
  offset: number,
  info: AttachmentInfo,
) {
  const { page, chunk } = decodePage(input, source, offset, info);
  const data = (download.data ??= {
    digest: page.digest,
    mimeType: page.mimeType,
    bytes: new Uint8Array(page.totalBytes),
    // Workspace versions identify a file snapshot, not a hash of its contents.
    hash: page.source.kind === 'workspace' ? undefined : crypto.createHash('sha256'),
  });
  if (
    page.digest !== data.digest ||
    page.mimeType !== data.mimeType ||
    page.totalBytes !== data.bytes.length
  ) {
    throw new Error('Attachment changed during download');
  }
  for (let i = 0; i < chunk.length; i++) data.bytes[offset + i] = chunk.charCodeAt(i);
  const end = offset + chunk.length;
  data.hash?.update(data.bytes.subarray(offset, end));
  return end;
}

async function queryPage(
  rootId: string,
  sessionId: string,
  source: PreviewSource,
  epoch: number,
  offset: number,
  info: AttachmentInfo | undefined,
  expectedVersion?: string,
): Promise<Page> {
  if (source.kind === 'workspace' || (info && !isPreviewableImage(info.mimeType))) {
    const page = await attachmentRange(rootId, epoch, {
      sessionId,
      path:
        source.kind === 'workspace'
          ? { bytesBase64: Buffer.from(source.path).toString('base64') }
          : { attachment: source },
      offset,
      // readFileRange also returns the MIME type, size and version. Request only
      // its minimum range until we know whether the file has a preview.
      limit: source.kind === 'workspace' && offset === 0 ? 1 : pageLimit(source, info),
      expectedVersion,
    });
    return {
      kind: 'ready',
      source,
      offset,
      data: page.dataBase64,
      digest: page.version,
      totalBytes: page.totalBytes,
      mimeType: page.mimeType,
    };
  }
  const input = { sessionId, source, offset } satisfies AgentAttachmentImageRead;
  return hostQuery<AgentAttachmentImagePage>('agent', 'attachmentImage', input, rootId, epoch);
}

function replyImageInfo(
  page: Pick<AgentAttachmentImagePage, 'mimeType' | 'totalBytes'>,
): AttachmentInfo {
  if (!isPreviewableImage(page.mimeType)) throw new Error('Unsupported reply image');
  // Tool projections have extensionless names. UIKit infers the share item's type from the URL.
  return {
    name: 'image.' + page.mimeType.slice('image/'.length),
    mimeType: page.mimeType,
    bytes: page.totalBytes,
  };
}

async function readAttachment(
  rootId: string,
  sessionId: string,
  source: PreviewSource,
  info: AttachmentInfo,
  first: Page,
  download: Download,
  epoch: number,
  current: () => boolean,
) {
  const expectedSource = JSON.stringify(sourceKey(source));
  let offset = 0;
  const pageBytes = pageLimit(source, info);
  let pages = 0;
  let shortened = false;
  let batch = [first];
  while (current()) {
    for (const page of batch) {
      const before = offset;
      offset = acceptPage(download, page, expectedSource, offset, info);
      const { bytes, digest, mimeType, hash } = download.data!;
      if (offset === bytes.length) {
        if (hash && 'sha256:' + hash.digest('hex') !== digest)
          throw new Error('Attachment digest mismatch');
        return new Blob([bytes], { type: mimeType });
      }
      if (++pages >= Math.ceil(bytes.length / pageBytes) + 64)
        throw new Error('Attachment exceeded its page budget');
      // The Host may shorten a page to fit the envelope. Restart at the
      // actual end, not the next speculative offset; never hash across a gap.
      const expected = before === 0 && source.kind === 'workspace' ? 1 : pageBytes;
      if (offset - before !== expected) {
        shortened = true;
        break;
      }
    }
    const start = offset;
    const count = Math.min(
      shortened ? 1 : pageWindow,
      Math.ceil((first.totalBytes - start) / pageBytes),
    );
    batch = await Promise.all(
      Array.from({ length: count }, (_, i) =>
        queryPage(rootId, sessionId, source, epoch, start + i * pageBytes, info, first.digest),
      ),
    );
  }
}

// History has no duration. Read just the movie header, skipping mdat by its
// declared size rather than downloading the payload as rows scroll into view.
async function movieDuration(
  rootId: string,
  sessionId: string,
  epoch: number,
  source: AgentAttachmentImageSource,
) {
  let offset = 0;
  let version: string | undefined;
  for (let reads = 0; reads < 3; reads++) {
    const page = await attachmentRange(rootId, epoch, {
      sessionId,
      path: { attachment: source },
      offset,
      limit: 4096,
      expectedVersion: version,
    });
    version = page.version;
    const data = atob(page.dataBase64);
    const u32 = (at: number) =>
      data.charCodeAt(at) * 0x1000000 +
      data.charCodeAt(at + 1) * 65536 +
      data.charCodeAt(at + 2) * 256 +
      data.charCodeAt(at + 3);
    let pos = 0;
    while (pos + 8 <= data.length) {
      const size = u32(pos);
      if (size < 8 || size > page.totalBytes - offset - pos) return;
      const box = data.slice(pos + 4, pos + 8);
      if (box === 'mvhd') {
        if (pos + 9 > data.length) break;
        const version = data.charCodeAt(pos + 8);
        if (version > 1) return;
        const wide = version === 1;
        const scale = pos + (wide ? 28 : 20);
        const end = scale + (wide ? 12 : 8);
        if (end > pos + size) return;
        if (end > data.length) break;
        const ticks = wide ? u32(scale + 4) * 0x100000000 + u32(scale + 8) : u32(scale + 4);
        if (u32(scale) && Number.isSafeInteger(ticks) && ticks > 0 && ticks !== 0xffffffff)
          return ticks / u32(scale);
        return;
      }
      pos += box === 'moov' ? 8 : size;
    }
    if (pos === 0 || offset + pos >= page.totalBytes) return;
    offset += pos;
  }
}

export function createAttachmentPreview(
  rootId: string,
  sessionId: string,
  active: Accessor<boolean>,
  generation: Accessor<number | undefined>,
) {
  // Only the active chat keeps a cache. Draft URLs belong to the composer.
  type Entry = {
    url: string;
    blob: Blob;
    epoch: number;
    digest: string;
    validatedSource: string;
    size?: ReturnType<typeof Image.getSize>;
  };
  type Row = {
    epoch: number;
    source: ReplyImageSource;
    listeners: Set<(entry?: Entry) => void>;
    bytes: number;
    failed: boolean;
  };
  const rows = new Map<string, Row>();
  const cache = new Map<string, Entry>();
  const cacheRevision = signal(0);
  const durations = new Map<string, Promise<number | undefined>>();
  let cachedBytes = 0;
  const state = signal<PreviewState | null>(null);
  const ownerOf = (source: PreviewSource) =>
    source.kind === 'artifact' ? (source.sessionId ?? sessionId) : sessionId;
  const keyFor = (source: PreviewSource) =>
    JSON.stringify([rootId, ownerOf(source), ...sourceKey(source, false)]);

  const evict = (key: string) => {
    const entry = cache.get(key)!;
    cache.delete(key);
    cacheRevision.update((n) => n + 1);
    cachedBytes -= entry.blob.size;
    for (const notify of rows.get(key)?.listeners ?? []) notify();
    URL.revokeObjectURL(entry.url);
  };
  const clearCache = () => {
    cancelDownload();
    durations.clear();
    for (const key of cache.keys()) evict(key);
  };

  let cacheEpoch: number | undefined | null = null;
  function syncEpoch() {
    const epoch = active() ? generation() : null;
    if (epoch !== cacheEpoch) {
      cacheEpoch = epoch;
      untracked(() => {
        const preview = state();
        if (epoch === null) state.set(null);
        else if (preview && preview.request.location.kind === 'remote' && preview.kind !== 'failed')
          state.set({ request: preview.request, kind: 'failed' });
        clearCache();
      });
    }
    return epoch;
  }

  function verifiedEntry(key: string, expectedSource: string, info: AttachmentInfo) {
    const entry = cache.get(key);
    if (
      entry?.validatedSource === expectedSource &&
      entry.blob.type === info.mimeType &&
      entry.blob.size === info.bytes
    )
      return entry;
  }

  // readAttachment already pipelines a window of Host calls. Run one window
  // per chat so a scroll cannot multiply it, and reserve space before assembly.
  type Read = Download & {
    key: string;
    preview?: Preview;
    done?: Promise<void>;
    abandoned?: boolean;
  };
  let reading: Read | undefined;
  function cancelDownload() {
    if (reading) releaseDownload(reading);
    reading = undefined;
  }

  function pinned(key: string, entry: Entry, preview: PreviewState | null) {
    return rows.has(key) || (preview?.kind === 'ready' && preview.url === entry.url);
  }

  function pump() {
    const epoch = syncEpoch();
    if (epoch == null || reading || !rows.size) return;
    const preview = state();
    let bytes = maxCacheBytes;
    let slots = maxCacheEntries;
    for (const [key, entry] of cache) {
      if (pinned(key, entry, preview)) {
        bytes -= entry.blob.size;
        slots--;
      }
    }
    for (const [key, row] of rows) {
      if (row.epoch !== epoch || row.failed) continue;
      const cached = cache.get(key);
      if (cached) {
        // A remounted path needs a version check, but not at the expense of a visible URL.
        if (row.source.kind !== 'workspace' || row.bytes > 0) continue;
        if (preview?.kind === 'ready' && preview.url === cached.url) continue;
      } else if (!slots || !bytes || row.bytes > bytes) continue;
      start(key, row.source, epoch);
      return;
    }
  }

  function inlineImage(address: Accessor<ReplyImageSource>) {
    const image = signal<{ url: string; size: { width: number; height: number } } | undefined>(
      undefined,
    );
    effect(() => {
      const epoch = syncEpoch();
      if (epoch == null) return;
      const source = address();
      // Cross-session reads require a tap, even for Markdown image nodes.
      if (source.kind === 'artifact' && source.sessionId) return;
      const key = keyFor(source);
      let row = rows.get(key);
      if (row?.epoch !== epoch) {
        row = { epoch, source, listeners: new Set(), bytes: 0, failed: false };
        rows.set(key, row);
      }
      const notify = (entry?: Entry) => {
        if (!entry || !isPreviewableImage(entry.blob.type)) return image.set(undefined);
        const current = () => row.listeners.has(notify) && cache.get(key) === entry;
        const { url } = entry;
        void (entry.size ??= Image.getSize(url)).then(
          (size) => {
            if (current()) image.set({ url, size });
          },
          (cause) => {
            if (current()) console.warn('Could not load reply image', cause);
          },
        );
      };
      row.listeners.add(notify);
      const cached = cache.get(key);
      if (cached && (source.kind !== 'workspace' || row.bytes)) notify(cached);
      else untracked(pump);
      cleanup(() => {
        row.listeners.delete(notify);
        image.set(undefined);
        if (row.listeners.size || rows.get(key) !== row) return;
        rows.delete(key);
        if (reading?.key === key && !reading.preview) {
          // Host calls cannot be aborted. Keep their slot until the window settles.
          reading.abandoned = true;
          releaseDownload(reading);
        }
        untracked(pump);
      });
    });
    return image;
  }

  function start(key: string, source: PreviewSource, epoch: number, preview?: Preview) {
    const job: Read = { key, preview };
    reading = job;
    job.done = load(job, source, epoch);
    return job.done;
  }

  async function load(job: Read, address: PreviewSource, epoch: number) {
    const owner = ownerOf(address);
    const source =
      address.kind === 'artifact' ? { kind: 'artifact' as const, id: address.id } : address;
    const { key } = job;
    const current = () => reading === job && !job.abandoned && active() && generation() === epoch;
    const expectedSource = JSON.stringify(sourceKey(source));
    try {
      const input = await queryPage(rootId, owner, source, epoch, 0, job.preview?.info);
      if (!current()) return;
      const info =
        source.kind === 'workspace'
          ? {
              name: source.path.slice(source.path.lastIndexOf('/') + 1),
              mimeType: input.mimeType,
              bytes: input.totalBytes,
            }
          : (job.preview?.info ?? replyImageInfo(input));
      const row = rows.get(key);
      if (source.kind === 'workspace') {
        const imageOnly = !job.preview || job.preview.imageOnly;
        const supported =
          isPreviewableImage(info.mimeType) ||
          (!imageOnly &&
            (isVideo(info.mimeType) || iosAttachments.supportsDocument(info.mimeType)));
        if (!supported || !info.bytes || info.bytes > maxPreviewBytes) {
          if (cache.has(key)) evict(key);
          if (row) row.failed = true;
          if (job.preview) {
            state.set(
              imageOnly
                ? { kind: 'failed', request: job.preview }
                : {
                    kind: 'file',
                    request: { ...job.preview, info },
                    path: source.path,
                    version: input.digest,
                  },
            );
          }
          return;
        }
      }
      const { page } = decodePage(input, expectedSource, 0, info);
      if (row) row.bytes = info.bytes;
      let entry = cache.get(key);
      // A newer history fence must authorize this address again.
      if (
        entry &&
        entry.digest === page.digest &&
        entry.blob.size === page.totalBytes &&
        entry.blob.type === page.mimeType
      ) {
        entry.validatedSource = expectedSource;
        cache.delete(key);
      } else {
        if (entry) evict(key);
        const full = () =>
          cache.size >= maxCacheEntries || cachedBytes + info.bytes > maxCacheBytes;
        const preview = state();
        for (const [other, cached] of cache) {
          if (!full()) break;
          if (!pinned(other, cached, preview)) evict(other);
        }
        // A tap outranks thumbnails. Displaced rows resume when space returns.
        if (!job.preview && full()) return;
        while (full()) evict(cache.keys().next().value!);
        const blob = await readAttachment(rootId, owner, source, info, page, job, epoch, current);
        if (!blob || !current()) return;
        entry = {
          url: URL.createObjectURL(blob),
          blob,
          epoch,
          digest: page.digest,
          validatedSource: expectedSource,
        };
        cachedBytes += blob.size;
      }
      cache.set(key, entry);
      cacheRevision.update((n) => n + 1);
      const mounted = rows.get(key);
      if (mounted) {
        mounted.bytes = info.bytes;
        mounted.failed = false;
      }
      if (job.preview)
        state.set({
          request: { ...job.preview, info },
          kind: 'ready',
          url: entry.url,
        });
      for (const notify of mounted?.listeners ?? []) notify(entry);
    } catch (cause) {
      if (!current()) return;
      console.warn('Could not load attachment', cause);
      if (source.kind === 'workspace' && cache.has(key)) evict(key);
      const row = rows.get(key);
      if (row) row.failed = true;
      if (job.preview) state.set({ request: job.preview, kind: 'failed' });
    } finally {
      if (reading === job) {
        cancelDownload();
        pump();
      }
    }
  }

  function close() {
    if (reading?.preview) {
      const row = rows.get(reading.key);
      if (row && (row.source.kind === 'artifact' || reading.preview.imageOnly))
        reading.preview = undefined;
      else cancelDownload();
    }
    state.set(null);
    pump();
  }

  async function open(preview: Preview) {
    const epoch = syncEpoch();
    if (epoch === null) return;
    if (isRemote(preview) && epoch !== undefined) {
      const source = preview.location.source;
      const key = keyFor(source);
      const entry = cache.get(key);
      const cached = preview.info
        ? verifiedEntry(key, JSON.stringify(sourceKey(source)), preview.info)
        : entry;
      if (cached && source.kind !== 'workspace') {
        if (reading?.preview) cancelDownload();
        cache.delete(key);
        cache.set(key, cached);
        const info =
          preview.info ??
          replyImageInfo({
            mimeType: cached.blob.type,
            totalBytes: cached.blob.size,
          });
        state.set({
          request: { ...preview, info },
          kind: 'ready',
          url: cached.url,
        });
        pump();
        return;
      }
      state.set({ request: preview, kind: 'loading' });
      if (
        (source.kind === 'artifact' ||
          (source.kind === 'workspace' && preview.imageOnly && !reading?.preview)) &&
        reading?.key === key &&
        !reading.abandoned
      ) {
        reading.preview = preview;
        return reading.done;
      }
      cancelDownload();
      return start(key, source, epoch, preview);
    }
    if (reading?.preview) cancelDownload();
    if (!isRemote(preview))
      state.set({ request: preview, kind: 'ready', url: preview.location.url });
    else state.set({ request: preview, kind: 'failed' });
    pump();
  }

  effect(() => {
    syncEpoch();
  });
  cleanup(clearCache);

  function cachedReplyImage(artifactId: string, url: string) {
    if (!active()) return;
    const entry = cache.get(keyFor({ kind: 'artifact', id: artifactId }));
    if (!entry || entry.url !== url || entry.epoch !== generation()) return;
    return {
      rootId,
      sessionId,
      generation: entry.epoch,
      artifactId,
      name: replyImageInfo({ mimeType: entry.blob.type, totalBytes: entry.blob.size }).name,
      blob: entry.blob,
    };
  }

  function documentGallery(
    supported: (mime: string) => boolean,
    supply: (index: number, url: string, mime: string, name: string) => Promise<void>,
  ) {
    const owner = state();
    const epoch = generation();
    if (owner?.kind !== 'ready' || epoch == null) return;
    const { messageItems, location } = owner.request;
    if (!messageItems || location.kind !== 'remote') return;
    const { source } = location;
    if (source.kind !== 'room' && source.kind !== 'history') return;
    const items = messageItems.flatMap((info, attachmentIndex) =>
      info.bytes > 0 && info.bytes <= maxPreviewBytes && supported(info.mimeType)
        ? [{ info, source: { ...source, attachmentIndex } }]
        : [],
    );
    const index = items.findIndex((item) => item.source.attachmentIndex === source.attachmentIndex);
    if (index < 0 || items.length < 2) return;

    let selected: { index: number } | null = null;
    let running = false;
    let disposed = false;
    const download: Download = {};
    const live = () => !disposed && state() === owner && active() && generation() === epoch;
    const serve = async () => {
      running = true;
      while (live() && selected !== null) {
        const request = selected;
        const item = items[request.index];
        const current = () => live() && selected === request;
        try {
          const first = await queryPage(rootId, sessionId, item.source, epoch, 0, item.info);
          const blob = await readAttachment(
            rootId,
            sessionId,
            item.source,
            item.info,
            first,
            download,
            epoch,
            current,
          );
          if (blob && current()) {
            const url = URL.createObjectURL(blob);
            try {
              await supply(request.index, url, item.info.mimeType, item.info.name);
            } finally {
              URL.revokeObjectURL(url);
            }
          }
        } catch (cause) {
          if (current()) {
            console.warn('Could not preview document', cause);
            state.set({
              kind: 'failed',
              request: {
                info: item.info,
                location: { kind: 'remote', source: item.source },
                messageItems,
              },
            });
          }
        } finally {
          releaseDownload(download);
        }
        if (selected === request) break;
      }
      running = false;
    };
    return {
      index,
      count: items.length,
      request(page: number | null) {
        selected = page === null ? null : { index: page };
        if (!running) void serve();
      },
      dispose() {
        disposed = true;
        releaseDownload(download);
      },
    };
  }

  return {
    state,
    documentGallery,
    inlineImage,
    cachedReplyImage,
    cachedUrl(info: AttachmentInfo, source: AgentAttachmentImageSource) {
      cacheRevision();
      if (!active()) return;
      const entry = verifiedEntry(keyFor(source), JSON.stringify(sourceKey(source)), info);
      if (entry && entry.epoch === generation()) return entry.url;
    },
    replyImage() {
      const preview = state();
      if (preview?.kind !== 'ready') return;
      const { location } = preview.request;
      if (
        location.kind === 'remote' &&
        location.source.kind === 'artifact' &&
        !location.source.sessionId
      )
        return cachedReplyImage(location.source.id, preview.url);
    },
    duration(source: AgentAttachmentImageSource) {
      const epoch = syncEpoch();
      if (epoch == null) return;
      const key = keyFor(source);
      const cached = durations.get(key);
      if (cached) return cached;
      if (durations.size === maxCacheEntries) durations.delete(durations.keys().next().value!);
      const read = movieDuration(rootId, sessionId, epoch, source).catch((cause) => {
        if (durations.get(key) === read) durations.delete(key);
        throw cause;
      });
      durations.set(key, read);
      return read;
    },
    open,
    cachedImage(index: number) {
      const gallery = state()?.request.gallery;
      if (!gallery || Math.abs(gallery.index - index) !== 1 || !gallery.items[index]) return;
      const { location, info } = gallery.items[index];
      if (location.kind === 'local') return location.url;
      if (syncEpoch() == null) return;
      cacheRevision();
      const key = keyFor(location.source);
      const entry = info
        ? verifiedEntry(key, JSON.stringify(sourceKey(location.source)), info)
        : cache.get(key);
      return entry && isPreviewableImage(entry.blob.type) ? entry.url : undefined;
    },
    goTo(index: number) {
      const gallery = state()?.request.gallery;
      if (!gallery || index === gallery.index || !gallery.items[index]) return;
      void open({
        ...gallery.items[index],
        imageOnly: true,
        gallery: { items: gallery.items, index },
      });
    },
    close,
    retry() {
      const preview = state();
      if (preview?.kind === 'failed') void open(preview.request);
    },
    displayFailed(url: string, message: string) {
      const preview = state();
      if (preview?.kind !== 'ready' || preview.url !== url) return;
      console.warn('Could not display attachment', message);
      if (preview.request.location.kind === 'remote') {
        const key = keyFor(preview.request.location.source);
        const row = rows.get(key);
        if (row) row.failed = true;
        evict(key);
      }
      state.set({ request: preview.request, kind: 'failed' });
      pump();
    },
  };
}

export type AttachmentPreview = ReturnType<typeof createAttachmentPreview>;

// StagedFile::new rejects path separators, colons and control characters;
// derive a safe temporary filename while retaining the original workspace path for Host reads.
export function workspaceExportName(path: string): string {
  const base = path.split('/').at(-1) ?? '';
  const safe = base.replace(/[\\:\p{Cc}]/gu, '_');
  return !safe || safe === '.' || safe === '..' ? 'file' : safe;
}

export async function exportWorkspaceFile(input: {
  rootId: string;
  sessionId: string;
  generation: number;
  path: string;
  expectedVersion?: string;
  current: () => boolean;
  onProgress: (percent: number) => void;
}): Promise<void> {
  const file = await iosAttachments.workspaceExport(workspaceExportName(input.path));
  try {
    const target = { bytesBase64: Buffer.from(input.path).toString('base64') };
    let offset = 0;
    let version = input.expectedVersion;
    while (input.current()) {
      const page = await attachmentRange(input.rootId, input.generation, {
        sessionId: input.sessionId,
        path: target,
        offset,
        limit: 256 * 1024,
        expectedVersion: version,
      });
      if (!input.current()) return;
      version = page.version;
      await file.append(page.dataBase64, page.bytesRead);
      if (!input.current()) return;
      offset += page.bytesRead;
      if (page.eof) {
        input.onProgress(100);
        await file.share();
        return;
      }
      input.onProgress(
        page.totalBytes > 0 ? Math.min(99, Math.floor((offset * 100) / page.totalBytes)) : 0,
      );
    }
  } finally {
    file.dispose();
  }
}
