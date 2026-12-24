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
import { ImageViewer } from './ImageViewer';
import { createText, errorText, UiError } from './text';
import { tr } from './locale';
import { Button, C, captionTextStyle, quietFocusStyle } from './ui';

type CachedMarkdownImage = {
  uri: string;
  actions?: FileActions;
  dimensions?: { width: number; height: number };
};
const MARKDOWN_IMAGE_CACHE_MAX = 128;
const IMAGE_KEY_SEP = '\u0000';
const markdownImageCache = new Map<string, CachedMarkdownImage>();

function getCachedImage(key: string): CachedMarkdownImage | undefined {
  const hit = markdownImageCache.get(key);
  if (!hit) return undefined;
  markdownImageCache.delete(key);
  markdownImageCache.set(key, hit);
  return hit;
}

function setCachedImage(key: string, entry: CachedMarkdownImage): void {
  markdownImageCache.delete(key);
  markdownImageCache.set(key, entry);
  while (markdownImageCache.size > MARKDOWN_IMAGE_CACHE_MAX) {
    const oldest = markdownImageCache.keys().next().value;
    if (oldest === undefined) break;
    markdownImageCache.delete(oldest);
  }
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
}) {
  const host = useHost();
  const target = props.image().src;
  const sessionId = props.sessionId;
  const cacheKey = sessionId + IMAGE_KEY_SEP + target;
  const cached = getCachedImage(cacheKey);
  const source = signal<{ uri: string; actions?: FileActions } | null>(
    cached ? { uri: cached.uri, actions: cached.actions } : null,
  );
  const dimensions = signal<{ width: number; height: number } | null>(cached?.dimensions ?? null);
  const error = createText();
  const viewing = signal(false);
  let reading: Reading | null = null;
  let button: ViewRef | undefined;
  let alive = true;
  const owns = () => alive && props.sessionId === sessionId && props.image().src === target;
  const read = () => {
    if (!owns()) return;
    const previous = reading;
    const request: Reading = { stream: null };
    reading = request;
    error.set('');
    source.set(null);
    dimensions.set(null);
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
        setCachedImage(cacheKey, { uri, dimensions: getCachedImage(cacheKey)?.dimensions });
        source.set({ uri });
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
        setCachedImage(cacheKey, {
          uri: captured.uri,
          actions,
          dimensions: getCachedImage(cacheKey)?.dimensions,
        });
        source.set({ uri: captured.uri, actions });
      } finally {
        await close(request);
      }
    })().catch((reason) => {
      if (owns() && reading === request) error.set(errorText(reason, 'Image unavailable'));
    });
  };
  cleanup(() => {
    alive = false;
    void close(reading).catch(() => {});
  });
  if (!cached) read();
  const name = () => props.image().alt || target;
  const width = () => dimensions()?.width;
  const aspectRatio = () => {
    const size = dimensions();
    return size && size.width > 0 && size.height > 0 ? size.width / size.height : undefined;
  };
  const activate = (selected: { sessionId: string; target: string }) => {
    if (!owns() || selected.sessionId !== sessionId || selected.target !== target) return;
    if (error()) read();
    else if (source() && dimensions()) viewing.set(true);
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
          const current = () => owns() && mounted && source() === captured;
          return (
            <Image
              src={captured.uri}
              role="image"
              accessibilityLabel={name()}
              onLoad={({ size }) => {
                if (current()) {
                  setCachedImage(cacheKey, {
                    uri: captured.uri,
                    actions: captured.actions,
                    dimensions: size,
                  });
                  dimensions.set(size);
                }
              }}
              onError={(reason) => {
                if (current()) {
                  markdownImageCache.delete(cacheKey);
                  dimensions.set(null);
                  error.set(reason.message);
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
        <Text style={{ ...captionTextStyle, color: error() ? C.danger : C.muted }}>
          {name()}
          {' · '}
          {error() ? error() : tr('Loading image…')}
        </Text>
      </If>
      <If when={error() && !props.linked}>
        <Text style={{ ...captionTextStyle, color: C.accentText }}>{tr('Retry image')}</Text>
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
          surface="bare"
          accessibilityLabel={tr(error() ? 'Retry image: {name}' : 'View full image: {name}', {
            name: name(),
          })}
          disabled={!error() && !dimensions()}
          onPress={inputAction(activate, { sessionId, target })}
          style={{
            padding: 0,
            maxWidth: '100%',
            alignItems: 'flex-start',
            backgroundColor: 'transparent',
          }}
          focusStyle={quietFocusStyle()}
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
