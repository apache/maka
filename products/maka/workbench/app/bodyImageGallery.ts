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

import { computed, context, platform, signal } from 'nsh';
import { TextView } from 'nsh/base';
import type { Host } from './host';
import type { GalleryImage, ResolvedGalleryImage } from './ImageViewer';
import {
  type BodyImageDescriptor,
  type BodyMarkdownSegmentImages,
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

export type BodyImageGallery = {
  readonly images: () => readonly GalleryImage[];
  readonly viewing: () => { readonly id: string; readonly restoreFocus?: () => boolean } | null;
  open(id: string, restoreFocus?: () => boolean): void;
  close(): void;
  reportLoaded(id: string, loaded: LoadedBodyImage): void;
  clearLoaded(id: string): void;
  canLoadMore(edge: 'start' | 'end'): boolean;
  onBoundary(edge: 'start' | 'end'): void;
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
const parseCache = new Map<string, readonly BodyMarkdownSegmentImages[]>();

/**
 * Extracts previewable Markdown image descriptors per rendered segment.
 * Results are memoized in a bounded LRU cache keyed by exact text and parse flags.
 */
export function extractBodyMarkdownSegmentImages(
  markdown: string,
  options: { streaming?: boolean; interactiveBlocks?: boolean; roomInvites?: boolean } = {},
): readonly BodyMarkdownSegmentImages[] {
  if (!markdown || !/!\[|<img\b/i.test(markdown)) return [];
  const streaming = options.streaming ?? false;
  const interactiveBlocks = options.interactiveBlocks ?? true;
  const roomInvites = options.roomInvites ?? true;
  const cacheKey = `${streaming ? '1' : '0'}:${interactiveBlocks ? '1' : '0'}:${roomInvites ? '1' : '0'}:${markdown}`;
  const cached = parseCache.get(cacheKey);
  if (cached !== undefined) {
    parseCache.delete(cacheKey);
    parseCache.set(cacheKey, cached);
    return cached;
  }
  const parts = interactiveBlocks
    ? splitSpecMarkdown(markdown)
    : [{ kind: 'markdown' as const, key: 'markdown', start: 0, text: markdown }];
  const segments =
    roomInvites && markdown.includes('maka://room-invite/v1?') ? withRoomInvitations(parts) : parts;
  const extensions = interactiveBlocks ? markdownExtensions : [];
  const result: BodyMarkdownSegmentImages[] = [];
  for (const segment of segments) {
    if (segment.kind !== 'markdown') continue;
    const doc = TextView.parse(
      segment.text,
      { streaming: interactiveBlocks, preserveLineBreaks: true },
      extensions,
    );
    const images = extractMarkdownImagesFromDocument(doc);
    if (images.length > 0) result.push({ segKey: segment.key, images });
  }
  if (parseCache.size >= PARSE_CACHE_LIMIT) {
    const oldest = parseCache.keys().next().value;
    if (oldest !== undefined) parseCache.delete(oldest);
  }
  parseCache.set(cacheKey, result);
  return result;
}

export function createBodyImageGallery(options: {
  host: Host;
  entries: () => readonly BodyImageDescriptor[];
  canLoadOlder?: () => boolean;
  loadOlder?: () => void;
  canLoadNewer?: () => boolean;
  loadNewer?: () => void;
}): BodyImageGallery {
  const loaded = new Map<string, LoadedBodyImage>();
  const loadedVersion = signal(0);
  const viewing = signal<{ readonly id: string; readonly restoreFocus?: () => boolean } | null>(
    null,
  );
  const attachmentUris = new Map<string, string>();
  const attachmentUri = (descriptor: Extract<BodyImageDescriptor, { kind: 'attachment' }>) => {
    let uri = attachmentUris.get(descriptor.id);
    if (!uri) {
      uri = options.host.assetUri(immutableAsset('attachment-image', descriptor.read));
      attachmentUris.set(descriptor.id, uri);
    }
    return uri;
  };
  const images = computed<GalleryImage[]>(() => {
    loadedVersion();
    return options.entries().map((descriptor): GalleryImage => {
      const known = loaded.get(descriptor.id);
      if (descriptor.kind === 'attachment') {
        return {
          id: descriptor.id,
          uri: known?.uri ?? attachmentUri(descriptor),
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

  return {
    images,
    viewing,
    open(id, restoreFocus) {
      viewing.set({ id, restoreFocus });
    },
    close() {
      const current = viewing();
      viewing.set(null);
      current?.restoreFocus?.();
    },
    reportLoaded(id, info) {
      const prev = loaded.get(id);
      if (
        prev &&
        prev.uri === info.uri &&
        prev.width === info.width &&
        prev.height === info.height &&
        prev.actions === info.actions
      )
        return;
      loaded.set(id, info);
      if (viewing() !== null) loadedVersion.set(loadedVersion() + 1);
    },
    clearLoaded(id) {
      if (!loaded.delete(id)) return;
      if (viewing() !== null) loadedVersion.set(loadedVersion() + 1);
    },
    canLoadMore(edge) {
      return edge === 'start'
        ? Boolean(options.canLoadOlder?.())
        : Boolean(options.canLoadNewer?.());
    },
    onBoundary(edge) {
      if (edge === 'start') options.loadOlder?.();
      else options.loadNewer?.();
    },
  };
}
