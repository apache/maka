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
import { cleanup, computed, effect, Image, signal, untracked, type Accessor } from 'nsh';
import type {
  AgentAttachmentImagePage,
  AgentAttachmentImageRead,
  AgentAttachmentImageSource,
} from '../../../../../packages/plugin-sdk/src/generated/runtime';
import { attachmentRange, hostQuery } from '../bridge';
import { isPreviewableImage, isVideo, type AttachmentInfo } from './attachments';
import type { ReplyImageSource } from './replyImages';
import { maxPreviewBytes } from './documentPreview';
import { readPages } from './attachmentTransfer';
import { historyAddressKey } from './chat';

export type { AgentAttachmentImageSource } from '../../../../../packages/plugin-sdk/src/generated/runtime';

export { replyGallery, type ReplyImageSource } from './replyImages';

type Local = { location: { kind: 'local'; url: string } };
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

function pageLimit(source: PreviewSource, info?: AttachmentInfo) {
  return source.kind === 'workspace' || (info && !isPreviewableImage(info.mimeType))
    ? 256 * 1024
    : 32 * 1024;
}
const digestFormat = /^sha256:[a-f0-9]{64}$/;
const maxCacheBytes = 48 * 1024 * 1024;
const maxCacheEntries = 24;

export function sourceKey(source: PreviewSource, fenced = true) {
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
  const pageBytes = pageLimit(source, info);
  const complete = await readPages(
    first,
    first.totalBytes,
    source.kind === 'workspace' ? 1 : pageBytes,
    pageBytes,
    current,
    (offset) => queryPage(rootId, sessionId, source, epoch, offset, info, first.digest),
    (page, offset) => acceptPage(download, page, expectedSource, offset, info),
  );
  if (!complete || !current()) return;
  const { bytes, digest, mimeType, hash } = download.data!;
  if (hash && 'sha256:' + hash.digest('hex') !== digest)
    throw new Error('Attachment digest mismatch');
  return new Blob([bytes], { type: mimeType });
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
    source: PreviewSource;
    info?: AttachmentInfo;
    listeners: Set<(entry?: Entry, failed?: boolean) => void>;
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
    const row = rows.get(key);
    if (row) for (const notify of row.listeners) notify(undefined, row.failed);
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
    source: PreviewSource;
    info?: AttachmentInfo;
    done?: Promise<void>;
    phase: 'assembling' | 'awaitingProbe' | 'abandoned';
    handoff?: {
      preview: Preview;
      source: PreviewSource;
      info: AttachmentInfo;
      probe: Promise<Page | undefined>;
      finish: (continuation?: Promise<void>) => void;
    };
  };
  let reading: Read | undefined;
  function cancelDownload() {
    if (reading) {
      reading.handoff?.finish();
      releaseDownload(reading);
    }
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
        if (
          (row.source.kind !== 'workspace' || row.bytes > 0) &&
          (!row.info || verifiedEntry(key, JSON.stringify(sourceKey(row.source)), row.info))
        )
          continue;
        if (preview?.kind === 'ready' && preview.url === cached.url) continue;
      } else if (!slots || !bytes || row.bytes > bytes) continue;
      start(key, row.source, epoch, undefined, row.info);
      return;
    }
  }

  function inlineImage(address: Accessor<ReplyImageSource | undefined>) {
    return inline(address);
  }

  function inlineAttachment(
    address: Accessor<{ source: AgentAttachmentImageSource; info: AttachmentInfo } | undefined>,
  ) {
    const failed = signal(false);
    const image = inline(
      () => address()?.source,
      () => address()?.info,
      failed.set,
    );
    return { image, failed };
  }

  function inline(
    address: Accessor<PreviewSource | undefined>,
    info?: Accessor<AttachmentInfo | undefined>,
    setFailed?: (failed: boolean) => void,
  ) {
    const image = signal<{ url: string; size: { width: number; height: number } } | undefined>(
      undefined,
    );
    const identity = computed(() => {
      const source = address();
      const details = info?.();
      if (!source || (source.kind === 'artifact' && source.sessionId)) return;
      return JSON.stringify([keyFor(source), details?.mimeType, details?.bytes]);
    });
    effect(() => {
      const epoch = syncEpoch();
      const target = identity();
      if (epoch == null || !target) return;
      const source = untracked(address)!;
      const details = untracked(() => info?.());
      const key = keyFor(source);
      let row = rows.get(key);
      if (row?.epoch !== epoch) {
        row = { epoch, source, info: details, listeners: new Set(), bytes: 0, failed: false };
        rows.set(key, row);
      }
      let currentSource = source;
      let currentInfo = details;
      let notification = 0;
      const notify = (entry?: Entry, failed = false) => {
        const revision = ++notification;
        setFailed?.(failed && matches(row.source, row.info, currentSource, currentInfo));
        const expectedSource = JSON.stringify(sourceKey(currentSource));
        if (currentInfo && entry !== verifiedEntry(key, expectedSource, currentInfo))
          entry = undefined;
        if (!entry || !isPreviewableImage(entry.blob.type)) return image.set(undefined);
        const current = () =>
          row.listeners.has(notify) &&
          notification === revision &&
          cache.get(key) === entry &&
          (!currentInfo || verifiedEntry(key, expectedSource, currentInfo) === entry);
        const { url } = entry;
        void (entry.size ??= Image.getSize(url)).then(
          (size) => {
            if (current()) image.set({ url, size });
          },
          (cause) => {
            if (current()) {
              setFailed?.(true);
              console.warn('Could not load reply image', cause);
            }
          },
        );
      };
      row.listeners.add(notify);
      effect(() => {
        const next = address();
        if (!next || keyFor(next) !== key) return;
        currentSource = next;
        currentInfo = info?.();
        if (!matches(row.source, row.info, currentSource, currentInfo)) {
          row.bytes = 0;
          row.failed = false;
          row.source = currentSource;
          row.info = currentInfo;
          for (const listener of row.listeners) listener();
        } else {
          row.source = currentSource;
          row.info = currentInfo;
        }
        const cached = currentInfo
          ? verifiedEntry(key, JSON.stringify(sourceKey(currentSource)), currentInfo)
          : cache.get(key);
        if (cached && (currentSource.kind !== 'workspace' || row.bytes)) notify(cached);
        else if (row.failed) notify(undefined, true);
        else untracked(pump);
      });
      cleanup(() => {
        row.listeners.delete(notify);
        image.set(undefined);
        setFailed?.(false);
        if (row.listeners.size || rows.get(key) !== row) return;
        rows.delete(key);
        if (reading?.key === key && !reading.preview && !reading.handoff) {
          reading.phase = 'abandoned';
          releaseDownload(reading);
        }
        untracked(pump);
      });
    });
    return image;
  }

  function matches(
    a: PreviewSource,
    aInfo: AttachmentInfo | undefined,
    b: PreviewSource,
    bInfo: AttachmentInfo | undefined,
  ) {
    return (
      JSON.stringify(sourceKey(a)) === JSON.stringify(sourceKey(b)) &&
      ((!aInfo && a.kind !== 'history') ||
        (aInfo?.mimeType === bInfo?.mimeType && aInfo?.bytes === bInfo?.bytes))
    );
  }

  function start(
    key: string,
    source: PreviewSource,
    epoch: number,
    preview?: Preview,
    info?: AttachmentInfo,
    first?: Page,
  ) {
    const job: Read = { phase: 'assembling', key, source, preview, info: preview?.info ?? info };
    reading = job;
    job.done = load(job, source, epoch, first);
    return job.done;
  }

  async function load(job: Read, address: PreviewSource, epoch: number, first?: Page) {
    const owner = ownerOf(address);
    const source =
      address.kind === 'artifact' ? { kind: 'artifact' as const, id: address.id } : address;
    const { key } = job;
    const current = () =>
      reading === job && job.phase !== 'abandoned' && active() && generation() === epoch;
    const expectedSource = JSON.stringify(sourceKey(source));
    try {
      const input =
        first ?? (await queryPage(rootId, owner, source, epoch, 0, job.preview?.info ?? job.info));
      if (!current()) return;
      const info =
        source.kind === 'workspace'
          ? {
              name: source.path.slice(source.path.lastIndexOf('/') + 1),
              mimeType: input.mimeType,
              bytes: input.totalBytes,
            }
          : (job.preview?.info ?? job.info ?? replyImageInfo(input));
      const row = rows.get(key);
      if (source.kind === 'workspace') {
        const imageOnly = !job.preview || job.preview.imageOnly;
        const supported =
          isPreviewableImage(info.mimeType) ||
          (!imageOnly &&
            (isVideo(info.mimeType) || iosAttachments.supportsDocument(info.mimeType)));
        const oversized = info.bytes > maxPreviewBytes;
        if (!supported || !info.bytes || oversized) {
          if (cache.has(key)) evict(key);
          if (row) row.failed = true;
          if (job.preview) {
            state.set(
              imageOnly && !oversized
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
      if (row && matches(row.source, row.info, address, job.info)) row.bytes = info.bytes;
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
        if (!job.preview && !job.handoff && full()) return;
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
      if (mounted && matches(mounted.source, mounted.info, address, job.info)) {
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
      const handoff = job.handoff;
      if (handoff) {
        job.phase = 'awaitingProbe';
        const probe = await handoff.probe;
        if (!current() || job.handoff !== handoff || !probe) return;
        if (
          entry.digest !== probe.digest ||
          entry.blob.type !== probe.mimeType ||
          entry.blob.size !== probe.totalBytes
        ) {
          job.handoff = undefined;
          cancelDownload();
          handoff.finish(start(key, handoff.source, epoch, handoff.preview, handoff.info, probe));
          return;
        }
        entry.validatedSource = JSON.stringify(sourceKey(handoff.source));
        cacheRevision.update((n) => n + 1);
        const row = rows.get(key);
        if (row && matches(row.source, row.info, handoff.source, handoff.info)) {
          row.bytes = entry.blob.size;
          row.failed = false;
          for (const notify of row.listeners) notify(entry);
        }
        state.set({
          request: { ...handoff.preview, info: handoff.info },
          kind: 'ready',
          url: entry.url,
        });
        handoff.finish();
      }
    } catch (cause) {
      if (!current()) return;
      const handoff = job.handoff;
      if (handoff) {
        job.phase = 'awaitingProbe';
        const probe = await handoff.probe;
        if (!current() || job.handoff !== handoff || !probe) return;
        console.warn('Could not load attachment', cause);
        job.handoff = undefined;
        cancelDownload();
        handoff.finish(start(key, handoff.source, epoch, handoff.preview, handoff.info, probe));
        return;
      }
      console.warn('Could not load attachment', cause);
      if (source.kind === 'workspace' && cache.has(key)) evict(key);
      const row = rows.get(key);
      if (row && matches(row.source, row.info, address, job.info)) {
        row.failed = true;
        for (const notify of row.listeners) notify(undefined, true);
      }
      if (job.preview) state.set({ request: job.preview, kind: 'failed' });
    } finally {
      if (reading === job) {
        cancelDownload();
        pump();
      }
    }
  }

  // Both callers already matched keyFor(source). A fence change affects
  // authorization, not whether the remaining bytes can still be assembled.
  function sameHistoryImage(job: Read, info: AttachmentInfo | undefined) {
    return (
      job.source.kind === 'history' &&
      !!info &&
      job.info?.mimeType === info.mimeType &&
      job.info.bytes === info.bytes
    );
  }

  function close() {
    if (reading?.handoff || reading?.preview) {
      const row = rows.get(reading.key);
      if (
        reading.phase === 'assembling' &&
        row &&
        (row.source.kind === 'history'
          ? sameHistoryImage(reading, row.info)
          : row.source.kind === 'artifact' || reading.preview?.imageOnly)
      ) {
        reading.handoff?.finish();
        reading.handoff = undefined;
        reading.preview = undefined;
      } else cancelDownload();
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
        if (reading?.preview || reading?.handoff) cancelDownload();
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
        source.kind === 'history' &&
        preview.info &&
        reading?.key === key &&
        reading.phase === 'assembling' &&
        sameHistoryImage(reading, preview.info) &&
        !matches(reading.source, reading.info, source, preview.info)
      ) {
        const job = reading;
        const info = preview.info;
        job.preview = undefined;
        job.handoff?.finish();
        let finish!: (continuation?: Promise<void>) => void;
        const completion = new Promise<void>((resolve) => {
          finish = resolve;
        });
        const handoff: NonNullable<Read['handoff']> = {
          preview,
          source,
          info,
          probe: Promise.resolve(undefined),
          finish,
        };
        job.handoff = handoff;
        handoff.probe = queryPage(rootId, ownerOf(source), source, epoch, 0, info)
          .then((input) => {
            if (reading !== job || job.handoff !== handoff) return;
            const { page } = decodePage(input, JSON.stringify(sourceKey(source)), 0, info);
            if (
              !job.data ||
              job.data.digest !== page.digest ||
              job.data.mimeType !== page.mimeType ||
              job.data.bytes.length !== page.totalBytes
            ) {
              job.handoff = undefined;
              cancelDownload();
              handoff.finish(start(key, source, epoch, preview, info, page));
              return;
            }
            return page;
          })
          .catch((cause) => {
            if (reading !== job || job.handoff !== handoff || !active() || generation() !== epoch)
              return;
            console.warn('Could not load attachment', cause);
            const row = rows.get(key);
            if (row && matches(row.source, row.info, source, info)) {
              row.failed = true;
              for (const notify of row.listeners) notify(undefined, true);
            }
            state.set({ request: preview, kind: 'failed' });
            cancelDownload();
            pump();
            return undefined;
          });
        return completion;
      }
      if (
        (source.kind === 'artifact' ||
          source.kind === 'history' ||
          (source.kind === 'workspace' && preview.imageOnly && !reading?.preview)) &&
        reading?.key === key &&
        reading.phase === 'assembling' &&
        (source.kind !== 'history' || matches(reading.source, reading.info, source, preview.info))
      ) {
        reading.handoff?.finish();
        reading.handoff = undefined;
        reading.preview = preview;
        return reading.done;
      }
      cancelDownload();
      return start(key, source, epoch, preview);
    }
    if (reading?.preview || reading?.handoff) cancelDownload();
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
    inlineAttachment,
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
        const source = preview.request.location.source;
        const failedRow = row && matches(row.source, row.info, source, preview.request.info);
        if (cache.get(key)?.url === url) evict(key);
        if (failedRow) {
          row.failed = true;
          for (const notify of row.listeners) notify(undefined, true);
        }
      }
      state.set({ request: preview.request, kind: 'failed' });
      pump();
    },
  };
}

export type AttachmentPreview = ReturnType<typeof createAttachmentPreview>;
