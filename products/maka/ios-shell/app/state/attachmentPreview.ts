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

import { cleanup, effect, Image, signal, untracked, type Accessor } from 'nsh';
import type {
  AgentAttachmentImagePage,
  AgentAttachmentImageRead,
  AgentAttachmentImageSource,
} from '../../../../../packages/plugin-sdk/src/generated/runtime';
import { attachmentRange, hostQuery } from '../bridge';
import { isPreviewableImage, type AttachmentInfo } from './attachments';
import { historyAddressKey } from './chat';

export type { AgentAttachmentImageSource } from '../../../../../packages/plugin-sdk/src/generated/runtime';

type Local = { location: { kind: 'local'; url: string } };
type Remote = { location: { kind: 'remote'; source: AgentAttachmentImageSource } };
type Attachment = (Local | Remote) & { info: AttachmentInfo };
type Gallery = { items: readonly Attachment[]; index: number };
type ReplyImage = {
  location: { kind: 'remote'; source: Extract<AgentAttachmentImageSource, { kind: 'artifact' }> };
  info?: never;
};
type Preview = (Attachment | ReplyImage) & { draftKey?: number; gallery?: Gallery };
type PreviewState =
  | { kind: 'loading' | 'failed'; request: Preview }
  | { kind: 'ready'; request: Preview & Attachment; url: string };

function isRemote(preview: Preview): preview is Preview & Remote {
  return preview.location.kind === 'remote';
}

const maxPreviewBytes = 32 * 1024 * 1024;
function pageLimit(info: AttachmentInfo) {
  return isPreviewableImage(info.mimeType) ? 32 * 1024 : 256 * 1024;
}
const digestFormat = /^sha256:[a-f0-9]{64}$/;
const maxCacheBytes = 48 * 1024 * 1024;
const maxCacheEntries = 24;

function sourceKey(source: AgentAttachmentImageSource, fenced = true) {
  switch (source.kind) {
    case 'uploaded':
    case 'artifact':
      return [source.kind, source.id];
    case 'room':
      return [source.kind, source.messageId, source.attachmentIndex];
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

const pageWindow = 4;

type Download = {
  data?: {
    digest: string;
    mimeType: string;
    bytes: Uint8Array<ArrayBuffer>;
    hash: ReturnType<typeof crypto.createHash>;
  };
};

function releaseDownload(download: Download) {
  // A Host call may still be suspended. Detach its assembly buffer without
  // waiting for that call or for the collector.
  download.data?.bytes.buffer.transfer(0);
  download.data = undefined;
}

function decodePage(
  page: AgentAttachmentImagePage,
  source: string,
  offset: number,
  info: AttachmentInfo,
) {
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
    page.data.length > Math.ceil(pageLimit(info) / 3) * 4
  ) {
    throw new Error('Invalid attachment page');
  }
  const chunk = atob(page.data);
  if (!chunk.length || chunk.length > pageLimit(info) || chunk.length > page.totalBytes - offset) {
    throw new Error('Invalid attachment chunk length');
  }
  return { page, chunk };
}

function acceptPage(
  download: Download,
  input: AgentAttachmentImagePage,
  source: string,
  offset: number,
  info: AttachmentInfo,
) {
  const { page, chunk } = decodePage(input, source, offset, info);
  const data = (download.data ??= {
    digest: page.digest,
    mimeType: page.mimeType,
    bytes: new Uint8Array(page.totalBytes),
    hash: crypto.createHash('sha256'),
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
  data.hash.update(data.bytes.subarray(offset, end));
  return end;
}

async function queryPage(
  rootId: string,
  sessionId: string,
  source: AgentAttachmentImageSource,
  epoch: number,
  offset: number,
  info: AttachmentInfo | undefined,
  expectedVersion?: string,
): Promise<AgentAttachmentImagePage> {
  if (info && !isPreviewableImage(info.mimeType)) {
    const page = await attachmentRange(rootId, epoch, {
      sessionId,
      path: { attachment: source },
      offset,
      limit: pageLimit(info),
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

function replyImageInfo(page: AgentAttachmentImagePage): AttachmentInfo {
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
  source: AgentAttachmentImageSource,
  info: AttachmentInfo,
  first: AgentAttachmentImagePage,
  download: Download,
  epoch: number,
  current: () => boolean,
) {
  const expectedSource = JSON.stringify(sourceKey(source));
  let offset = 0;
  const pageBytes = pageLimit(info);
  let pages = 0;
  let shortened = false;
  let batch = [first];
  while (current()) {
    for (const page of batch) {
      const before = offset;
      offset = acceptPage(download, page, expectedSource, offset, info);
      const { bytes, digest, mimeType, hash } = download.data!;
      if (offset === bytes.length) {
        if ('sha256:' + hash.digest('hex') !== digest)
          throw new Error('Attachment digest mismatch');
        return new Blob([bytes], { type: mimeType });
      }
      if (++pages >= Math.ceil(bytes.length / pageBytes) + 64)
        throw new Error('Attachment exceeded its page budget');
      // The Host may shorten a page to fit the envelope. Restart at the
      // actual end, not the next speculative offset; never hash across a gap.
      if (offset - before !== pageBytes) {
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
  const cache = new Map<
    string,
    {
      url: string;
      blob: Blob;
      epoch: number;
      digest: string;
      validatedSource: string;
    }
  >();
  const durations = new Map<string, Promise<number | undefined>>();
  let cachedBytes = 0;
  const state = signal<PreviewState | null>(null);
  let downloading: Download | undefined;
  const cancelDownload = () => {
    if (downloading) releaseDownload(downloading);
    downloading = undefined;
  };
  const close = () => {
    cancelDownload();
    state.set(null);
  };
  const keyFor = (source: AgentAttachmentImageSource) =>
    JSON.stringify([rootId, sessionId, ...sourceKey(source, false)]);

  const evict = (key: string) => {
    const entry = cache.get(key)!;
    cache.delete(key);
    cachedBytes -= entry.blob.size;
    URL.revokeObjectURL(entry.url);
  };
  const clearCache = () => {
    durations.clear();
    for (const key of cache.keys()) evict(key);
  };

  function verifiedEntry(key: string, expectedSource: string, info: AttachmentInfo) {
    const entry = cache.get(key);
    if (
      entry?.validatedSource === expectedSource &&
      entry.blob.type === info.mimeType &&
      entry.blob.size === info.bytes
    )
      return entry;
  }

  // Inline images belong to virtualized rows, not to the modal. Bound the
  // number of page windows and the encoded bytes held by mounted rows.
  const pending = new Set<() => Promise<void>>();
  let reading = 0;
  let inlineBytes = 0;
  function pump() {
    while (reading < 2 && pending.size) {
      const next = pending.values().next().value!;
      pending.delete(next);
      reading++;
      void next().finally(() => {
        reading--;
        pump();
      });
    }
  }

  function inlineImage(id: Accessor<string>) {
    const image = signal<
      { url: string; size: { width: number; height: number }; request(): Preview } | undefined
    >(undefined);
    effect(() => {
      const epoch = generation();
      if (!active() || epoch === undefined) return;
      const source = { kind: 'artifact', id: id() } as const;
      const location = { kind: 'remote', source } as const;
      let mounted = true;
      let url: string | undefined;
      let reserved = 0;
      const download: Download = {};
      const current = () => mounted && active() && generation() === epoch;
      const load = async () => {
        try {
          const first = await queryPage(rootId, sessionId, source, epoch, 0, undefined);
          if (!current()) return;
          const info = replyImageInfo(first);
          if (
            !Number.isSafeInteger(info.bytes) ||
            info.bytes <= 0 ||
            info.bytes > maxCacheBytes - inlineBytes
          )
            return;
          const { digest } = first;
          reserved = info.bytes;
          inlineBytes += reserved;
          const blob = await readAttachment(
            rootId,
            sessionId,
            source,
            info,
            first,
            download,
            epoch,
            current,
          );
          if (!blob || !current()) return;
          url = URL.createObjectURL(blob);
          const size = await Image.getSize(url);
          if (!current()) return;
          image.set({
            url,
            size,
            request() {
              if (current()) remember(source, blob, epoch, digest);
              return { location, info };
            },
          });
        } catch (cause) {
          if (!current()) return;
          if (url) URL.revokeObjectURL(url);
          url = undefined;
          console.warn('Could not load reply image', cause);
        } finally {
          if (mounted && !url) {
            inlineBytes -= reserved;
            reserved = 0;
          }
          releaseDownload(download);
        }
      };
      pending.add(load);
      untracked(pump);
      cleanup(() => {
        mounted = false;
        pending.delete(load);
        releaseDownload(download);
        inlineBytes -= reserved;
        if (url) URL.revokeObjectURL(url);
        image.set(undefined);
      });
    });
    return image;
  }

  function remember(source: AgentAttachmentImageSource, blob: Blob, epoch: number, digest: string) {
    const key = keyFor(source);
    if (cache.has(key)) evict(key);
    const url = URL.createObjectURL(blob);
    cache.set(key, {
      url,
      blob,
      epoch,
      digest,
      validatedSource: JSON.stringify(sourceKey(source)),
    });
    cachedBytes += blob.size;
    while (cache.size > maxCacheEntries || cachedBytes > maxCacheBytes) {
      evict(cache.keys().next().value!);
    }
    return url;
  }

  async function open(preview: Preview) {
    if (!active()) return;
    cancelDownload();
    if (!isRemote(preview)) {
      state.set({ request: preview, kind: 'ready', url: preview.location.url });
      return;
    }
    const { location } = preview;
    const epoch = generation();
    if (epoch === undefined) {
      state.set({ request: preview, kind: 'failed' });
      return;
    }
    const key = keyFor(location.source);
    const expectedSource = JSON.stringify(sourceKey(location.source));
    if (preview.info) {
      const cached = verifiedEntry(key, expectedSource, preview.info);
      if (cached) {
        cache.delete(key);
        cache.set(key, cached);
        state.set({ request: preview, kind: 'ready', url: cached.url });
        return;
      }
    }
    const previous = cache.get(key);
    const download: Download = {};
    downloading = download;
    state.set({ request: preview, kind: 'loading' });
    // A Host query doesn't expose an abort handle. Stop after the in-flight
    // window and discard its replies (including when reopening the same image).
    const current = () => downloading === download && active() && generation() === epoch;
    try {
      const input = await queryPage(rootId, sessionId, location.source, epoch, 0, preview.info);
      if (!current()) return;
      const info = preview.info ?? replyImageInfo(input);
      const { page } = decodePage(input, expectedSource, 0, info);
      const request = { ...preview, info };
      // A newer history fence must authorize this address again. Matching content
      // can then reuse the already verified bytes without downloading them again.
      if (
        previous &&
        previous.digest === page.digest &&
        previous.blob.size === page.totalBytes &&
        previous.blob.type === page.mimeType
      ) {
        previous.validatedSource = expectedSource;
        cache.delete(key);
        cache.set(key, previous);
        state.set({ request, kind: 'ready', url: previous.url });
        return;
      }
      if (previous) evict(key);
      while (
        cache.size &&
        (cache.size >= maxCacheEntries || cachedBytes + page.totalBytes > maxCacheBytes)
      ) {
        evict(cache.keys().next().value!);
      }
      const blob = await readAttachment(
        rootId,
        sessionId,
        location.source,
        info,
        page,
        download,
        epoch,
        current,
      );
      if (!blob || !current()) return;
      const url = remember(location.source, blob, epoch, page.digest);
      state.set({ request, kind: 'ready', url });
    } catch (cause) {
      if (!current()) return;
      console.warn('Could not load attachment', cause);
      state.set({ request: preview, kind: 'failed' });
    } finally {
      if (downloading === download) cancelDownload();
    }
  }

  effect(() => {
    const shown = active();
    generation();
    untracked(() => {
      if (!shown) close();
      else {
        cancelDownload();
        const preview = state();
        if (preview && preview.request.location.kind === 'remote' && preview.kind !== 'failed') {
          state.set({ request: preview.request, kind: 'failed' });
        }
      }
      clearCache();
    });
  });
  cleanup(() => {
    close();
    clearCache();
  });

  return {
    state,
    inlineImage,
    replyImage() {
      const preview = state();
      if (preview?.kind !== 'ready' || !active()) return;
      const { location, info } = preview.request;
      if (location.kind !== 'remote' || location.source.kind !== 'artifact') return;
      const entry = cache.get(keyFor(location.source));
      if (!entry || entry.url !== preview.url || entry.epoch !== generation()) return;
      return {
        rootId,
        sessionId,
        generation: entry.epoch,
        artifactId: location.source.id,
        name: info.name,
        blob: entry.blob,
      };
    },
    duration(source: AgentAttachmentImageSource) {
      const epoch = generation();
      if (epoch === undefined || !active()) return;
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
      if (!gallery || Math.abs(gallery.index - index) !== 1) return;
      const { location, info } = gallery.items[index];
      if (location.kind === 'local') return location.url;
      return verifiedEntry(
        keyFor(location.source),
        JSON.stringify(sourceKey(location.source)),
        info,
      )?.url;
    },
    goTo(index: number) {
      const gallery = state()?.request.gallery;
      if (!gallery || index === gallery.index || !gallery.items[index]) return;
      void open({ ...gallery.items[index], gallery: { items: gallery.items, index } });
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
      if (preview.request.location.kind === 'remote')
        evict(keyFor(preview.request.location.source));
      state.set({ request: preview.request, kind: 'failed' });
    },
  };
}

export type AttachmentPreview = ReturnType<typeof createAttachmentPreview>;
