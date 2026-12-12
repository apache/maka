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

import { cleanup, effect, signal, Text, View, WebView } from 'nsh';
import type { AgentAttachmentImageRead } from '../../../../../packages/plugin-sdk/src/index.js';
import type { WorkspaceFileTarget } from '../workspaceFileState';
import { useHost, type MediaViewerRequest } from '../host';
import { Icon } from '../Icon';
import { C, captionTextStyle, radius } from '../ui';

const MEDIA_EXTENSIONS = new Set([
  'wav',
  'mp3',
  'm4a',
  'ogg',
  'oga',
  'flac',
  'aac',
  'aiff',
  'aif',
  'opus',
  'mp4',
  'm4v',
  'mov',
  'webm',
  'mkv',
  'avi',
  'flv',
  '3gp',
  'ogv',
]);

export function isMediaFileName(name: string): boolean {
  const dot = name.lastIndexOf('.');
  if (dot < 0 || dot === name.length - 1) return false;
  return MEDIA_EXTENSIONS.has(name.slice(dot + 1).toLowerCase());
}

export type MediaPreview = {
  kind: 'attachment';
  sessionId: string;
  source: AgentAttachmentImageRead['source'];
  name: string;
  mimeType: string;
  bytes: number;
};

type MediaOpener = (media: MediaPreview) => boolean;
// Plugin UI bundles (composer, conversations, workspace-files) each bundle their own copy of
// this module inside the shared workbench JS realm; key the registry on a global symbol so
// attachment clicks in composer/history reach the Stage opener registered by workspace-files.
const MEDIA_OPENERS_KEY = Symbol.for('maka.workbench.mediaOpeners');
function mediaOpeners(): Set<MediaOpener> {
  const hostGlobal = globalThis as Record<PropertyKey, unknown>;
  let set = hostGlobal[MEDIA_OPENERS_KEY] as Set<MediaOpener> | undefined;
  if (!set) {
    set = new Set<MediaOpener>();
    hostGlobal[MEDIA_OPENERS_KEY] = set;
  }
  return set;
}

export function registerMediaOpener(opener: MediaOpener): () => void {
  const openers = mediaOpeners();
  openers.add(opener);
  return () => {
    openers.delete(opener);
  };
}

export function openMediaInStage(media: MediaPreview): boolean {
  for (const opener of mediaOpeners()) {
    if (opener(media)) return true;
  }
  return false;
}

const formatBytes = (bytes: number): string =>
  bytes < 1024
    ? `${bytes} B`
    : bytes < 1024 * 1024
      ? `${Math.ceil(bytes / 1024)} KB`
      : `${(bytes / (1024 * 1024)).toFixed(1)} MB`;

type PlayerState =
  | { kind: 'loading' }
  | { kind: 'ready'; token: string; url: string }
  | { kind: 'unavailable' }
  | { kind: 'error'; message: string };

export function MediaViewer(props: {
  request: MediaViewerRequest;
  name: string;
  mimeType: string;
  bytes: number;
  revision?: () => number;
}) {
  const host = useHost();
  const state = signal<PlayerState>({ kind: 'loading' });
  let activeToken: string | null = null;
  let generation = 0;

  const revokeActive = () => {
    const token = activeToken;
    activeToken = null;
    if (token !== null) {
      void host.closeMediaViewer?.(token).catch(() => {});
    }
  };

  effect(() => {
    props.revision?.();
    const myGen = ++generation;
    revokeActive();
    state.set({ kind: 'loading' });

    if (!host.openMediaViewer) {
      state.set({ kind: 'unavailable' });
      return;
    }

    void (async () => {
      try {
        const available = await WebView.available();
        if (myGen !== generation) return;
        if (!available) {
          state.set({ kind: 'unavailable' });
          return;
        }
        const opened = await host.openMediaViewer!(props.request);
        if (myGen !== generation) {
          void host.closeMediaViewer?.(opened.token).catch(() => {});
          return;
        }
        activeToken = opened.token;
        state.set({ kind: 'ready', token: opened.token, url: opened.url });
      } catch (err) {
        if (myGen !== generation) return;
        state.set({
          kind: 'error',
          message: err instanceof Error ? err.message : String(err),
        });
      }
    })();
  });

  cleanup(() => {
    generation += 1;
    revokeActive();
  });

  const isVideo = () => props.mimeType.startsWith('video/');

  return (
    <View style={{ flex: 1, minHeight: 0, backgroundColor: C.background }}>
      <If when={state().kind === 'ready'}>
        <WebView
          src={(state() as { kind: 'ready'; url: string }).url}
          allowNavigation={['127.0.0.1']}
          incognito
          style={{ flex: 1, minHeight: 0 }}
          onError={({ message }) => {
            state.set({ kind: 'error', message: message || 'Media playback failed.' });
          }}
        />
      </If>
      <If when={state().kind !== 'ready'}>
        <View
          style={{
            flex: 1,
            minHeight: 0,
            alignItems: 'center',
            justifyContent: 'center',
            padding: 24,
            gap: 8,
          }}
        >
          <View
            style={{
              alignItems: 'center',
              gap: 8,
              padding: 16,
              borderRadius: radius(8),
              backgroundColor: C.surface,
              maxWidth: 420,
            }}
          >
            <Icon name={isVideo() ? 'video' : 'audio'} color={C.secondary} />
            <Text style={[{ color: C.text }, { numberOfLines: 1 }]}>{props.name}</Text>
            <Text style={{ ...captionTextStyle, color: C.muted }}>
              {props.mimeType} · {formatBytes(props.bytes)}
            </Text>
            <If when={state().kind === 'error'}>
              <Text style={{ ...captionTextStyle, color: C.danger }}>
                {(state() as { kind: 'error'; message: string }).message}
              </Text>
            </If>
          </View>
        </View>
      </If>
    </View>
  );
}

export function workspaceMediaRequest(target: WorkspaceFileTarget): MediaViewerRequest {
  return {
    kind: 'file',
    sessionId: target.sessionId,
    path: target.path,
  };
}
