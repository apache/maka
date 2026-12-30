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

import { computed, context, platform, signal, untracked } from 'nsh';
import { TextView } from 'nsh/base';
import type { Host } from './host';
import type { GalleryImage, ResolvedGalleryImage } from './ImageViewer';
import {
  type BodyImageDescriptor,
  type BodyMarkdownSegmentImages,
  createBoundedLoadedMap,
  createMarkdownImageSegmentCache,
  extractMarkdownImagesFromDocument,
} from './bodyImageGalleryCore';
import { diskFileActions, type FileActions } from './fileActions';
import { immutableAsset } from './immutableAsset';
import { withRoomInvitations } from './RoomInviteCard';
import { markdownExtensions } from './SpecView';
import { splitSpecMarkdown } from './spec/session.ts';
import { UiError } from './text';

export type LoadedBodyImage = {
  readonly uri: string;
  readonly width?: number;
  readonly height?: number;
  readonly actions?: FileActions;
};

export type BodyImageGallerySession = {
  readonly start: string;
  readonly images: () => readonly GalleryImage[];
  release(): void;
};

export type BodyImageGallery = {
  readonly images: () => readonly GalleryImage[];
  readonly viewing: () => { readonly id: string; readonly restoreFocus?: () => boolean } | null;
  open(id: string, restoreFocus?: () => boolean): boolean;
  acquire(id: string): BodyImageGallerySession | null;
  close(): void;
  reportLoaded(id: string, loaded: LoadedBodyImage, owner?: object): void;
  clearLoaded(id: string, owner?: object): void;
};

// Shared across bundled plugin boundaries (e.g. Conversation plugin and workbench components).
const GALLERY_CONTEXT = Symbol.for('maka.bodyImageGalleryContext');
const sharedGallery = globalThis as {
  [GALLERY_CONTEXT]?: ReturnType<typeof context<BodyImageGallery | null>>;
};
const bodyImageGalleryContext = (sharedGallery[GALLERY_CONTEXT] ??=
  context<BodyImageGallery | null>(null));

export const BodyImageGalleryProvider = bodyImageGalleryContext.Provider;

export function useBodyImageGallery(): BodyImageGallery | null {
  return bodyImageGalleryContext();
}

export async function resolveMarkdownImageSource(
  host: Host,
  sessionId: string,
  target: string,
): Promise<ResolvedGalleryImage> {
  const selected = await host.markdownSource(sessionId, target);
  if (selected.kind !== 'disk') {
    const uri =
      host.resolveImageUri &&
      (selected.uri.startsWith('asset:/tool-image/') ||
        selected.uri.startsWith('asset:/attachment-image/') ||
        selected.uri.startsWith('asset:/remote-image/'))
        ? await host.resolveImageUri(selected.uri)
        : selected.uri;
    return { uri };
  }
  const stream = await host.readFile({ sessionId, path: selected.path, imageOnly: true });
  try {
    const captured = await stream.readFile();
    if (captured.kind === 'absent') throw new UiError('This file no longer exists.');
    if (captured.kind === 'changed')
      throw new UiError('This file changed while it was being read. Refresh to capture it again.');
    if (captured.kind !== 'image') throw new UiError('This file is not a supported image.');
    return {
      uri: captured.uri,
      actions: diskFileActions(host, platform.idiom, sessionId, selected.path),
    };
  } finally {
    await stream.close().catch(() => {});
  }
}

const PARSE_CACHE_LIMIT = 512;
const LOADED_CACHE_LIMIT = 128;
const parseCache =
  createMarkdownImageSegmentCache<readonly BodyMarkdownSegmentImages[]>(PARSE_CACHE_LIMIT);

/**
 * Extracts previewable Markdown image descriptors per rendered segment.
 * Finalized messages are memoized in a bounded LRU cache; streaming messages
 * bypass the cache so growing prefixes never evict finalized entries.
 */
export function extractBodyMarkdownSegmentImages(
  markdown: string,
  options: { streaming?: boolean; interactiveBlocks?: boolean; roomInvites?: boolean } = {},
): readonly BodyMarkdownSegmentImages[] {
  if (!markdown || !/!\[|<img\b/i.test(markdown)) return [];
  const streaming = options.streaming ?? false;
  const interactiveBlocks = options.interactiveBlocks ?? true;
  const roomInvites = options.roomInvites ?? true;
  const cacheKey = `${interactiveBlocks ? '1' : '0'}:${roomInvites ? '1' : '0'}:${markdown}`;
  return parseCache.getOrCompute(cacheKey, { streaming }, () => {
    const parts = interactiveBlocks
      ? splitSpecMarkdown(markdown)
      : [{ kind: 'markdown' as const, key: 'markdown', start: 0, text: markdown }];
    const segments =
      roomInvites && markdown.includes('maka://room-invite/v1?')
        ? withRoomInvitations(parts)
        : parts;
    const extensions = interactiveBlocks ? markdownExtensions : [];
    const result: BodyMarkdownSegmentImages[] = [];
    for (const segment of segments) {
      if (segment.kind !== 'markdown') continue;
      const doc = TextView.parse(
        segment.text,
        { streaming: interactiveBlocks && streaming, preserveLineBreaks: true },
        extensions,
      );
      const images = extractMarkdownImagesFromDocument(doc);
      if (images.length > 0) result.push({ segKey: segment.key, images });
    }
    return result;
  });
}

export type ActiveSegmentMemo = {
  extract(
    key: string,
    markdown: string,
    options: { streaming?: boolean; interactiveBlocks?: boolean; roomInvites?: boolean },
  ): readonly BodyMarkdownSegmentImages[];
  prune(seenKeys: ReadonlySet<string>): void;
  clear(): void;
};

/**
 * Per-collector memo active only while a gallery viewer is open, preventing
 * >512-message sequential scans from thrashing the global LRU parse cache and
 * releasing all references immediately when the viewer closes.
 */
export function createActiveSegmentMemo(): ActiveSegmentMemo {
  const entries = new Map<
    string,
    { text: string; flags: string; segments: readonly BodyMarkdownSegmentImages[] }
  >();
  return {
    extract(key, markdown, options) {
      if (!markdown || !/!\[|<img\b/i.test(markdown)) {
        entries.delete(key);
        return [];
      }
      if (options.streaming) {
        entries.delete(key);
        return extractBodyMarkdownSegmentImages(markdown, options);
      }
      const flags = `${options.interactiveBlocks === false ? '0' : '1'}:${options.roomInvites === false ? '0' : '1'}`;
      const prev = entries.get(key);
      if (prev && prev.text === markdown && prev.flags === flags) return prev.segments;
      const segments = extractBodyMarkdownSegmentImages(markdown, options);
      entries.set(key, { text: markdown, flags, segments });
      return segments;
    },
    prune(seenKeys) {
      for (const key of entries.keys()) {
        if (!seenKeys.has(key)) entries.delete(key);
      }
    },
    clear() {
      entries.clear();
    },
  };
}

function sameLoadedBodyImage(a: LoadedBodyImage, b: LoadedBodyImage): boolean {
  return a.uri === b.uri && a.width === b.width && a.height === b.height && a.actions === b.actions;
}

export function createBodyImageGallery(options: {
  host: Host;
  collectEntries: () => readonly BodyImageDescriptor[];
  canOpen?: () => boolean;
  onIdle?: () => void;
}): BodyImageGallery {
  const loaded = createBoundedLoadedMap<LoadedBodyImage>(LOADED_CACHE_LIMIT, sameLoadedBodyImage);
  const loadedVersion = signal(0);
  const activeCount = signal(0);
  const viewing = signal<{ readonly id: string; readonly restoreFocus?: () => boolean } | null>(
    null,
  );
  let ownViewingActive = false;

  const retainActive = () => {
    activeCount.set(untracked(activeCount) + 1);
  };
  const releaseActive = () => {
    const next = Math.max(0, untracked(activeCount) - 1);
    activeCount.set(next);
    if (next === 0) options.onIdle?.();
  };

  const images = computed<GalleryImage[]>(() => {
    if (activeCount() === 0) return [];
    loadedVersion();
    return options.collectEntries().map((descriptor): GalleryImage => {
      const known = loaded.get(descriptor.id);
      if (descriptor.kind === 'attachment') {
        return {
          id: descriptor.id,
          uri:
            known?.uri ??
            options.host.assetUri(immutableAsset('attachment-image', descriptor.read)),
          title: descriptor.title,
          ...(known?.width !== undefined && known?.height !== undefined
            ? { width: known.width, height: known.height }
            : {}),
          ...(known?.actions ? { actions: known.actions } : {}),
        };
      }
      if (known) {
        return {
          id: descriptor.id,
          uri: known.uri,
          title: descriptor.title,
          ...(known.width !== undefined && known.height !== undefined
            ? { width: known.width, height: known.height }
            : {}),
          ...(known.actions ? { actions: known.actions } : {}),
        };
      }
      return {
        id: descriptor.id,
        title: descriptor.title,
        resolve: () =>
          resolveMarkdownImageSource(options.host, descriptor.sessionId, descriptor.src),
      };
    });
  });

  const hasEntry = (id: string) => {
    const found = untracked(() => options.collectEntries().some((entry) => entry.id === id));
    if (!found && untracked(activeCount) === 0) options.onIdle?.();
    return found;
  };

  return {
    images,
    viewing,
    open(id, restoreFocus) {
      if (options.canOpen && !untracked(options.canOpen)) return false;
      if (!hasEntry(id)) return false;
      if (!ownViewingActive) {
        ownViewingActive = true;
        retainActive();
      }
      viewing.set({ id, restoreFocus });
      return true;
    },
    acquire(id) {
      if (!hasEntry(id)) return null;
      retainActive();
      let released = false;
      return {
        start: id,
        images,
        release() {
          if (released) return;
          released = true;
          releaseActive();
        },
      };
    },
    close() {
      const current = untracked(viewing);
      viewing.set(null);
      if (ownViewingActive) {
        ownViewingActive = false;
        releaseActive();
      }
      current?.restoreFocus?.();
    },
    reportLoaded(id, info, owner) {
      if (!loaded.set(id, info, owner)) return;
      if (untracked(activeCount) > 0) loadedVersion.set(untracked(loadedVersion) + 1);
    },
    clearLoaded(id, owner) {
      if (!loaded.delete(id, owner)) return;
      if (untracked(activeCount) > 0) loadedVersion.set(untracked(loadedVersion) + 1);
    },
  };
}
