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

import { cleanup, inputAction, platform, signal, Text, View, Image } from 'nsh';
import type { ViewRef } from 'nsh';
import type { TextViewImage } from 'nsh/base';
import { useHost, type Host } from './host';
import { diskFileActions, type FileActions } from './fileActions';
import { useBodyImageGallery } from './bodyImageGallery';
import { ImageViewer } from './ImageViewer';
import { createText, errorText, UiError, type UiText } from './text';
import { tr } from './locale';
import {
  Button,
  FONT_SIZES,
  resolveFocusRingStyle,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';
import {
  createInitialMarkdownImageState,
  onMarkdownImageElementError,
  onMarkdownImageReadFailure,
  onMarkdownImageReadStart,
  onMarkdownImageReadSuccess,
  type CachedMarkdownImage,
  type MarkdownImageLoadState,
} from './markdownImageStateCore';

type DiskImagePath = Parameters<typeof diskFileActions>[3];

function sameDiskPath(a: DiskImagePath | undefined, b: DiskImagePath | undefined): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return JSON.stringify(a) === JSON.stringify(b);
}

const MARKDOWN_IMAGE_CACHE_MAX = 128;
const IMAGE_KEY_SEP = '\u0000';
const markdownImageCaches = new WeakMap<Host, Map<string, CachedMarkdownImage<DiskImagePath>>>();

function cacheForHost(host: Host): Map<string, CachedMarkdownImage<DiskImagePath>> {
  let cache = markdownImageCaches.get(host);
  if (!cache) {
    cache = new Map();
    markdownImageCaches.set(host, cache);
  }
  return cache;
}

function getCachedImage(host: Host, key: string): CachedMarkdownImage<DiskImagePath> | undefined {
  const cache = cacheForHost(host);
  const hit = cache.get(key);
  if (!hit) return undefined;
  cache.delete(key);
  cache.set(key, hit);
  return hit;
}

function setCachedImage(host: Host, key: string, entry: CachedMarkdownImage<DiskImagePath>): void {
  const cache = cacheForHost(host);
  cache.delete(key);
  cache.set(key, entry);
  while (cache.size > MARKDOWN_IMAGE_CACHE_MAX) {
    const oldest = cache.keys().next().value;
    if (oldest === undefined) break;
    cache.delete(oldest);
  }
}

function deleteCachedImage(host: Host, key: string): void {
  markdownImageCaches.get(host)?.delete(key);
}

type Reading = { stream: Awaited<ReturnType<Host['readFile']>> | null };
const close = async (reading: Reading | null) => {
  const stream = reading?.stream;
  if (reading) reading.stream = null;
  await stream?.close();
};

// One real native inline attachment remains mounted through loading and failure.
// Its source atom and paragraph layout are owned by the surrounding Text.
export function MarkdownImageView(props: {
  image(): TextViewImage;
  sessionId: string;
  linked: boolean;
  flow: 'block' | 'inline';
  lineHeight: number;
  galleryId?: string | (() => string | undefined);
}) {
  const host = useHost();
  const gallery = !props.linked ? useBodyImageGallery() : null;
  const resolveGalleryId = () =>
    typeof props.galleryId === 'function' ? props.galleryId() : props.galleryId;
  const target = props.image().src;
  const sessionId = props.sessionId;
  const cacheKey = sessionId + IMAGE_KEY_SEP + target;
  const cached = getCachedImage(host, cacheKey);
  let loadState: MarkdownImageLoadState<DiskImagePath, UiText> =
    createInitialMarkdownImageState(cached);
  const source = signal<{
    uri: string;
    actions?: FileActions;
    kind: 'immutable' | 'disk';
    diskPath?: DiskImagePath;
  } | null>(
    loadState.source
      ? {
          uri: loadState.source.uri,
          kind: loadState.source.kind,
          diskPath: loadState.source.diskPath,
          actions:
            loadState.source.kind === 'disk' && loadState.source.diskPath
              ? diskFileActions(host, platform.idiom, sessionId, loadState.source.diskPath)
              : undefined,
        }
      : null,
  );
  const dimensions = signal<{ width: number; height: number } | null>(loadState.dimensions);
  const error = createText();
  const viewing = signal(false);
  let reading: Reading | null = null;
  let button: ViewRef | undefined;
  let alive = true;
  const owns = () => alive && props.sessionId === sessionId && props.image().src === target;
  const galleryOwnerToken = {};
  let reportedGalleryId: string | null = null;
  const syncGalleryLoaded = (
    nextSource: { uri: string; actions?: FileActions } | null,
    nextDimensions: { width: number; height: number } | null,
  ) => {
    const galleryId = resolveGalleryId();
    if (!gallery) return;
    if (reportedGalleryId && reportedGalleryId !== galleryId) {
      gallery.clearLoaded(reportedGalleryId, galleryOwnerToken);
      reportedGalleryId = null;
    }
    if (!galleryId) return;
    if (nextSource) {
      reportedGalleryId = galleryId;
      gallery.reportLoaded(
        galleryId,
        {
          uri: nextSource.uri,
          width: nextDimensions?.width,
          height: nextDimensions?.height,
          actions: nextSource.actions,
        },
        galleryOwnerToken,
      );
    } else {
      gallery.clearLoaded(galleryId, galleryOwnerToken);
      if (reportedGalleryId === galleryId) reportedGalleryId = null;
    }
  };
  if (source()) syncGalleryLoaded(source(), dimensions());
  const applyState = (
    next: MarkdownImageLoadState<DiskImagePath, UiText>,
    options?: { actions?: FileActions; replaceSource?: boolean },
  ) => {
    loadState = next;
    if (next.source === null) {
      if (source() !== null) source.set(null);
      syncGalleryLoaded(null, null);
    } else if (options?.replaceSource) {
      const nextSource = {
        uri: next.source.uri,
        kind: next.source.kind,
        diskPath: next.source.diskPath,
        actions: options.actions,
      };
      source.set(nextSource);
      syncGalleryLoaded(nextSource, next.dimensions);
    }
    dimensions.set(next.dimensions);
    error.set(next.error ?? '');
  };
  const read = (options?: { silent?: boolean }) => {
    if (!owns()) return;
    const silent = options?.silent === true;
    const previous = reading;
    const request: Reading = { stream: null };
    reading = request;
    applyState(onMarkdownImageReadStart(loadState, silent));
    void (async () => {
      await close(previous);
      if (!owns() || reading !== request) return;
      const selected = await host.markdownSource(sessionId, target);
      if (!owns() || reading !== request) return;
      if (selected.kind !== 'disk') {
        const uri =
          host.resolveImageUri &&
          (selected.uri.startsWith('asset:/tool-image/') ||
            selected.uri.startsWith('asset:/attachment-image/'))
            ? await host.resolveImageUri(selected.uri)
            : selected.uri;
        if (!owns() || reading !== request) return;
        const previousCached = getCachedImage(host, cacheKey);
        const preservedDimensions =
          previousCached?.uri === uri ? previousCached.dimensions : undefined;
        setCachedImage(host, cacheKey, {
          kind: 'immutable',
          uri,
          dimensions: preservedDimensions,
        });
        const settled = onMarkdownImageReadSuccess(
          loadState,
          { kind: 'immutable', uri },
          preservedDimensions,
          sameDiskPath,
          false,
        );
        applyState(settled.state, { replaceSource: settled.replaceSource });
        return;
      }
      const stream = await host.readFile({ sessionId, path: selected.path, imageOnly: true });
      if (!owns() || reading !== request) {
        await stream.close();
        return;
      }
      request.stream = stream;
      try {
        const captured = await stream.readFile();
        if (!owns() || reading !== request) return;
        if (captured.kind === 'absent') throw new UiError('This file no longer exists.');
        if (captured.kind === 'changed')
          throw new UiError(
            'This file changed while it was being read. Refresh to capture it again.',
          );
        if (captured.kind !== 'image') throw new UiError('This file is not a supported image.');
        const actions = diskFileActions(host, platform.idiom, sessionId, selected.path);
        const previousCached = getCachedImage(host, cacheKey);
        const preservedDimensions =
          previousCached?.uri === captured.uri ? previousCached.dimensions : undefined;
        setCachedImage(host, cacheKey, {
          kind: 'disk',
          uri: captured.uri,
          diskPath: selected.path,
          dimensions: preservedDimensions,
        });
        const settled = onMarkdownImageReadSuccess(
          loadState,
          { kind: 'disk', uri: captured.uri, diskPath: selected.path },
          preservedDimensions,
          sameDiskPath,
          Boolean(source()?.actions),
        );
        applyState(settled.state, { actions, replaceSource: settled.replaceSource });
      } finally {
        await close(request);
      }
    })()
      .catch((reason) => {
        if (owns() && reading === request) {
          const failed = onMarkdownImageReadFailure<DiskImagePath, UiText>(
            errorText(reason, 'Image unavailable'),
          );
          if (failed.invalidateCache) deleteCachedImage(host, cacheKey);
          applyState(failed.state);
        }
      })
      .finally(() => {
        if (reading === request) reading = null;
      });
  };
  cleanup(() => {
    alive = false;
    if (reportedGalleryId) {
      gallery?.clearLoaded(reportedGalleryId, galleryOwnerToken);
      reportedGalleryId = null;
    }
    void close(reading).catch(() => {});
  });
  if (!cached) read();
  else if (cached.kind === 'disk') read({ silent: true });
  const name = () => props.image().alt || target;
  const width = () => dimensions()?.width;
  const aspectRatio = () => {
    const size = dimensions();
    return size && size.width > 0 && size.height > 0 ? size.width / size.height : undefined;
  };
  const activate = (selected: { sessionId: string; target: string }) => {
    if (!owns() || selected.sessionId !== sessionId || selected.target !== target) return;
    if (error()) {
      read();
      return;
    }
    const active = source();
    const size = dimensions();
    if (!active || !size) return;
    const galleryId = resolveGalleryId();
    if (gallery && galleryId) {
      reportedGalleryId = galleryId;
      gallery.reportLoaded(
        galleryId,
        {
          uri: active.uri,
          width: size.width,
          height: size.height,
          actions: active.actions,
        },
        galleryOwnerToken,
      );
      if (
        gallery.open(galleryId, () => {
          if (!owns() || !button) return false;
          button.focus();
          return true;
        })
      ) {
        return;
      }
      gallery.clearLoaded(galleryId, galleryOwnerToken);
      if (reportedGalleryId === galleryId) reportedGalleryId = null;
    }
    viewing.set(true);
  };
  const content = () => (
    <View style={{ gap: 4, width: width(), maxWidth: '100%' }}>
      <Each of={source() && !error() ? [source()!] : []} key={(image) => image.uri}>
        {(image) => {
          const captured = image();
          let mounted = true;
          cleanup(() => {
            mounted = false;
          });
          const current = () => owns() && mounted && source()?.uri === captured.uri;
          return (
            <Image
              src={captured.uri}
              role="image"
              accessibilityLabel={name()}
              onLoad={({ size }) => {
                if (current()) {
                  const active = source();
                  setCachedImage(host, cacheKey, {
                    kind: active?.kind ?? captured.kind,
                    uri: captured.uri,
                    diskPath: active?.diskPath ?? captured.diskPath,
                    dimensions: size,
                  });
                  loadState = { ...loadState, dimensions: size };
                  dimensions.set(size);
                  syncGalleryLoaded(active ?? captured, size);
                }
              }}
              onError={(reason) => {
                if (current()) {
                  const next = onMarkdownImageElementError(loadState, reason.message);
                  if (next.invalidateCache) deleteCachedImage(host, cacheKey);
                  applyState(next.state);
                  if (next.retryRead && !reading) read();
                }
              }}
              style={[
                {
                  width: width() === undefined ? undefined : '100%',
                  maxWidth: '100%',
                  height: dimensions() ? undefined : props.lineHeight,
                  aspectRatio: aspectRatio(),
                  flexShrink: 0,
                },
                { pointerEvents: 'none', objectFit: 'contain' },
              ]}
            />
          );
        }}
      </Each>
      <If when={error() || !dimensions()}>
        <Text
          style={{
            fontSize: FONT_SIZES.secondary,
            lineHeight: useResolvedTheme().terminal ? 16 : 20,
            color: error()
              ? resolveSurfaceStatusForeground(useResolvedTheme(), 'panel', 'danger')
              : useResolvedTheme().surfaces.panel.foregrounds.muted,
          }}
        >
          {name()}
          {' · '}
          {error() ? error() : tr('Loading image…')}
        </Text>
      </If>
      <If when={error() && !props.linked}>
        <Text
          style={{
            fontSize: FONT_SIZES.secondary,
            lineHeight: useResolvedTheme().terminal ? 16 : 20,
            color: useResolvedTheme().surfaces.panel.foregrounds.accentText,
          }}
        >
          {tr('Retry image')}
        </Text>
      </If>
    </View>
  );
  return (
    <View
      style={[
        { width: props.flow === 'block' ? '100%' : undefined, maxWidth: '100%' },
        { pointerEvents: props.linked ? 'none' : undefined },
      ]}
    >
      <If when={!props.linked} else={content()}>
        <Button
          ref={(node) => {
            button = node;
          }}
          emphasis="bare"
          accessibilityLabel={tr(error() ? 'Retry image: {name}' : 'View full image: {name}', {
            name: name(),
          })}
          disabled={!error() && !dimensions()}
          onPress={inputAction(activate, { sessionId, target })}
          style={{
            padding: 0,
            maxWidth: '100%',
            flexDirection: 'column',
            alignItems: 'flex-start',
            justifyContent: 'flex-start',
            backgroundColor: 'transparent',
          }}
          focusStyle={resolveFocusRingStyle(useResolvedTheme())}
        >
          {content()}
        </Button>
      </If>
      <If when={viewing() && source() && dimensions()}>
        <ImageViewer
          images={[{ ...source()!, ...dimensions()!, title: name() }]}
          close={() => {
            viewing.set(false);
            if (owns()) button?.focus();
          }}
        />
      </If>
    </View>
  );
}
