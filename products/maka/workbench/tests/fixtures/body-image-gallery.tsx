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

import { Buffer } from 'buffer';
import { effect, host as fixture, mount, Scroll, signal, Text, View } from 'nsh';
import type {
  AgentRoomMessage,
  WorkspaceViewHandle,
} from '../../../../packages/plugin-sdk/src/index.js';
import { SessionSurface } from '../../../../../plugins/agent/conversations/ui/SessionSurface';
import { appearance } from '../../app/appearance';
import { HistoryAttachments } from '../../app/Attachments';
import { BakaReply } from '../../app/BakaReply';
import type { BakaTranscriptMessage } from '../../app/bakaTranscript';
import {
  BodyImageGalleryProvider,
  createBodyImageGallery,
  extractBodyMarkdownSegmentImages,
} from '../../app/bodyImageGallery';
import { buildBodyImageDescriptors } from '../../app/bodyImageGalleryCore';
import type { Row } from '../../app/history';
import { HostProvider, type Host } from '../../app/host';
import type { ImagePreview } from '../../app/ImageThumbnail';
import { type GalleryImage, ImageViewer } from '../../app/ImageViewer';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { MarkdownBody } from '../../app/MarkdownBody';
import { RoomMessageRow } from '../../app/RoomMessageRow';
import { bindStageShortcuts, ResourcePane } from '../../app/stage/ResourcePane';
import { createResources } from '../../app/stage/resources';
import { C, lineWidth } from '../../app/ui';

const SESSION_ID = 'sess-gallery';
const ROOM_ID = 'room-gallery';

const PNGS = {
  userAtt:
    'data:image/png;base64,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',
  mdSame:
    'data:image/png;base64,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',
  bakaMd:
    'data:image/png;base64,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',
  bakaArt:
    'data:image/png;base64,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',
  roomMd:
    'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAUAAAADICAYAAACZBDirAAAFfUlEQVR42u3UyVECARRFUQJxAppJpZkah1SIx4AMw4Rc68IVVS7+W0hJcxY3gf9fncH7W/MlSZfYwBEkAVCSAChJAJQkAErSRQHYtVe/dB10U+w26C5oWGwUNA5qik2CpkGzYvOgRdB9sYegx6BlsTZoFbQutgnaBu2KdUH7oKdiz0EvQa9HARCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCA/wXAz4+D/rhzANCfTrEDAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAGiYAAQhAAAqAAiAABUABEIACoAAIQAFQAASgACgAAlAAFAABKAAKgAAUAAVAAAqAAiAABUABEIACoAAIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAA0TAACEIAAFAAFQAAKgAIgAAVAARCAAqAACEABUAAEoAAoAAJQABQAASgACoAAFAAFQAAKgAIgAAEIQAEQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEoAPoTAAEoAAqAABQABUAACoACIAAFQAEQgAKgAAhAAVAABKAAKAACUAAUAAEoAAqAABQABUAAAhCAdgBAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEDDBCAAAQhAAVAABKAAKAACUAAUAAEoAAqAABQABcBeAXjcsNgoaBzUFJsETYNmxeZBi7MA8KdlsTZoFbQutgnaBu2KdUH7IAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAAQgAAEIQAACEIAABCAAAQhAAAIQgAAEIAABCEAAAhCAAATgCQGUpL4HQEkAlCQAShIAJQmAktTLvgHz0QmZCvKXxgAAAABJRU5ErkJggg==',
  roomAtt:
    'data:image/png;base64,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',
};

const ASSISTANT_MD = [
  'Here are two occurrences of the same diagram plus a linked badge:',
  '',
  '![First shot](attachment:same)',
  '',
  '[![Linked badge](attachment:linked)](https://example.com)',
  '',
  '![Second shot](attachment:same)',
].join('\n');

const BAKA_MD = 'Baka synthesis chart:\n\n![Baka chart](attachment:baka-md)';
const ROOM_MD = 'Shared room architecture:\n\n![Room diagram](attachment:room-md)';
const DETAILS_MD = [
  '<details>',
  '<summary>Collapsed group</summary>',
  '',
  '![Hidden same](attachment:same)',
  '',
  '</details>',
  '',
  '![Visible same](attachment:same)',
  '',
  'Paragraph separating the two visible images.',
  '',
  '![Third same](attachment:same)',
].join('\n');

const TABLE_MD = [
  'Body lead:',
  '',
  '![Empty placeholder]()',
  '',
  '![Body lead](attachment:same)',
  '',
  '| Preview | Variant |',
  '| --- | --- |',
  '| ![Table repeated](attachment:same) | ![Table distinct](attachment:baka-md) |',
  '| ![Table third](attachment:same) | ![Table fourth](attachment:room-md) |',
  '',
  '![Body tail](attachment:same)',
].join('\n');

const STREAMING_MD = [
  'Streaming lead:',
  '',
  '![Stream lead](attachment:same)',
  '',
  '- ![List first](attachment:same)',
  '- ![List second](attachment:baka-md)',
  '',
  '| Col A | Col B |',
  '| --- | --- |',
  '| ![Grid first](attachment:same) | ![Grid second](attachment:room-md) |',
].join('\n');

const assistantRow: Row = {
  key: 'a1',
  messageId: 'a1',
  role: 'assistant',
  field: 'body',
  text: ASSISTANT_MD,
  prefix: true,
  closedAt: 1,
};

const detailsRow: Row = {
  key: 'd1',
  messageId: 'd1',
  role: 'assistant',
  field: 'body',
  text: DETAILS_MD,
  prefix: true,
  closedAt: 1,
};

const tableRow: Row = {
  key: 'tbl1',
  messageId: 'tbl1',
  role: 'assistant',
  field: 'body',
  text: TABLE_MD,
  prefix: true,
  closedAt: 1,
};

const streamingRow: Row = {
  key: 'str1',
  messageId: 'str1',
  role: 'assistant',
  field: 'body',
  text: STREAMING_MD,
  prefix: true,
};

const userPosition = {
  kind: 'live' as const,
  sequence: 1,
  fact: 0,
  itemIndex: 0,
};

const userAttachments = [
  {
    name: 'user-shot.png',
    mimeType: 'image/png',
    kind: 'image' as const,
    bytes: 4096,
  },
];

const bakaMessages: BakaTranscriptMessage[] = [
  {
    sequence: 1,
    turnKey: 't1',
    text: BAKA_MD,
    at: 1_735_000_000_000,
    attachments: [
      {
        id: 'art-1',
        name: 'artifact-shot.png',
        mimeType: 'image/png',
        kind: 'image',
        bytes: 3840,
      },
    ],
  },
];

const roomMessages: AgentRoomMessage[] = [
  {
    id: 'rm-1',
    sequence: 1,
    at: 1_735_000_000_000,
    author: { kind: 'agent', sessionId: 'agent-1' },
    content: {
      text: ROOM_MD,
      attachments: [],
    },
    reactions: [],
    pinned: false,
    deliveryStates: [],
  },
  {
    id: 'rm-2',
    sequence: 2,
    at: 1_735_000_060_000,
    author: { kind: 'human' },
    content: {
      text: 'Attached the latest room snapshot.',
      attachments: [
        {
          name: 'room-photo.jpg',
          mimeType: 'image/jpeg',
          kind: 'image',
          bytes: 2048,
        },
      ],
    },
    reactions: [],
    pinned: false,
    deliveryStates: [],
  },
];

type FixtureCounters = {
  onOpenBrowser(url: string): void;
  onRemoteResolve(uri: string): void;
  onStreamClose(): void;
  onHostOpenLink(): void;
  onImageOnlyRead(): void;
  failNextRemoteResolve: () => boolean;
  setPendingSlowLink(
    deferred: {
      resolve: (value: Awaited<ReturnType<Host['openLink']>>) => void;
      reject: (reason: unknown) => void;
    } | null,
  ): void;
  setPendingSlowRead(
    deferred: {
      resolve: (
        value: Awaited<ReturnType<Awaited<ReturnType<Host['readFile']>>['readFile']>>,
      ) => void;
    } | null,
  ): void;
};

function createFixtureHost(counters: FixtureCounters): Host {
  return {
    assetUri(asset: string) {
      const encoded = asset.split('/').pop() ?? '';
      const padded = encoded.replace(/-/g, '+').replace(/_/g, '/');
      let kind: string | undefined;
      try {
        const parsed = JSON.parse(Buffer.from(padded, 'base64').toString('utf8')) as {
          source?: { kind?: string };
        };
        kind = parsed.source?.kind;
      } catch {
        kind = undefined;
      }
      if (kind === 'artifact') return PNGS.bakaArt;
      if (kind === 'room') return PNGS.roomAtt;
      return PNGS.userAtt;
    },
    markdownSource: async (_sessionId: string, target: string) => {
      if (target === 'attachment:same') return { kind: 'image' as const, uri: PNGS.mdSame };
      if (target === 'attachment:baka-md') return { kind: 'image' as const, uri: PNGS.bakaMd };
      if (target === 'attachment:room-md') return { kind: 'image' as const, uri: PNGS.roomMd };
      return { kind: 'image' as const, uri: PNGS.userAtt };
    },
    resolveImageUri: async (uri: string) => {
      const normalized = uri.replace(/#retry=\d+$/, '');
      if (
        normalized === 'asset:/remote-image/remote-chart' ||
        normalized === 'asset:/remote-image/remote-chart-b'
      ) {
        counters.onRemoteResolve(uri);
        if (counters.failNextRemoteResolve()) {
          throw new Error('transient proxy timeout');
        }
        return normalized.endsWith('-b') ? PNGS.userAtt : PNGS.bakaMd;
      }
      return uri;
    },
    openBrowser: async (url: string) => {
      counters.onOpenBrowser(url);
    },
    openLink: async (target: string) => {
      counters.onHostOpenLink();
      if (target === 'file:///work/maka/slow-link.png') {
        return await new Promise((resolve, reject) => {
          counters.setPendingSlowLink({ resolve, reject });
        });
      }
      if (target === 'file:///work/maka/local-shot.png') {
        return {
          kind: 'file' as const,
          path: { absolute: '/work/maka/local-shot.png' },
          title: undefined,
          line: undefined,
          endLine: undefined,
          column: undefined,
        };
      }
      if (target === 'file:///work/maka/disguised.png') {
        return {
          kind: 'file' as const,
          path: { absolute: '/work/maka/disguised.png' },
          title: undefined,
          line: undefined,
          endLine: undefined,
          column: undefined,
        };
      }
      if (target === 'file:///work/maka/slow-disguised.png') {
        return {
          kind: 'file' as const,
          path: { absolute: '/work/maka/slow-disguised.png' },
          title: undefined,
          line: undefined,
          endLine: undefined,
          column: undefined,
        };
      }
      if (target === 'file:///work/maka/demo.png') {
        return {
          kind: 'file' as const,
          path: { absolute: '/work/maka/demo.png' },
          title: undefined,
          line: undefined,
          endLine: undefined,
          column: undefined,
        };
      }
      if (target === 'file:///work/maka/missing.png') {
        return {
          kind: 'file' as const,
          path: { absolute: '/work/maka/missing.png' },
          title: undefined,
          line: undefined,
          endLine: undefined,
          column: undefined,
        };
      }
      if (target === 'https://cdn.example.com/remote-chart.png') {
        return {
          kind: 'remote-image' as const,
          uri: 'asset:/remote-image/remote-chart',
          externalUrl: 'https://cdn.example.com/remote-chart.png',
          title: 'remote-chart.png',
          hostname: 'cdn.example.com',
        };
      }
      return null;
    },
    readFile: async (input: { path: { absolute?: string }; imageOnly?: boolean }) => {
      const abs = input.path?.absolute;
      if (input.imageOnly) counters.onImageOnlyRead();
      let closed = false;
      return {
        readFile: async () => {
          if (abs === '/work/maka/local-shot.png') {
            return {
              kind: 'image' as const,
              uri: PNGS.userAtt,
              mimeType: 'image/png',
              version: 'v1',
              digest: 'd-local',
              bytes: 64,
            };
          }
          if (abs === '/work/maka/disguised.png') {
            if (input.imageOnly) {
              return { kind: 'binary' as const, bytes: 18 };
            }
            return {
              kind: 'text' as const,
              rows: {
                length: 1,
                at: () => ({ offset: 0, line: 1, text: 'not actually a png' }),
                originalText: () => 'not actually a png',
                metadata: () => ({ kind: 'text', version: 'v1', digest: 'd-fake', bytes: 18 }),
              },
              version: 'v1',
              digest: 'd-fake',
              bytes: 18,
            };
          }
          if (abs === '/work/maka/slow-disguised.png') {
            if (input.imageOnly) {
              return await new Promise((resolve) => {
                counters.setPendingSlowRead({ resolve });
              });
            }
            return {
              kind: 'text' as const,
              rows: {
                length: 1,
                at: () => ({ offset: 0, line: 1, text: 'late slow disguised body' }),
                originalText: () => 'late slow disguised body',
                metadata: () => ({ kind: 'text', version: 'v1', digest: 'd-slow', bytes: 24 }),
              },
              version: 'v1',
              digest: 'd-slow',
              bytes: 24,
            };
          }
          if (abs === '/work/maka/demo.png') {
            return { kind: 'unsupported' as const, fileKind: 'directory' as const };
          }
          return { kind: 'absent' as const };
        },
        close: async () => {
          if (closed) return;
          closed = true;
          if (abs === '/work/maka/slow-disguised.png' && input.imageOnly) {
            counters.onStreamClose();
          }
        },
      };
    },
    subscribe: async () => ({
      next: () => new Promise(() => {}),
      close: async () => {},
    }),
    query: async (_endpoint: string, method: string) => {
      if (method === 'listDirectory') {
        return {
          entries: [
            {
              name: 'nested.txt',
              kind: 'file',
              path: { absolute: '/work/maka/demo.png/nested.txt' },
            },
          ],
          next: null,
        };
      }
      if (method === 'history') {
        const userText = 'User attachment message';
        const assistantText = [
          '[Remote Chart](https://cdn.example.com/remote-chart.png)',
          '',
          '[Disguised File](file:///work/maka/disguised.png)',
          '',
          '[Slow File](file:///work/maka/slow-link.png)',
        ].join('\n');
        return {
          kind: 'ready',
          through: 2,
          chunks: [
            {
              position: userPosition,
              order: { path: [1], itemIndex: 0 },
              offset: 0,
              totalBytes: Buffer.byteLength(userText, 'utf8'),
              field: 'body',
              messageId: 'float-u1',
              turnId: 'float-t1',
              timestamp: 1_735_000_000_000,
              role: 'user',
              text: userText,
              attachments: userAttachments,
            },
            {
              position: { kind: 'live', sequence: 2, fact: 0, itemIndex: 0 },
              order: { path: [2], itemIndex: 0 },
              offset: 0,
              totalBytes: Buffer.byteLength(assistantText, 'utf8'),
              field: 'body',
              messageId: 'float-a1',
              turnId: 'float-t1',
              finalAnswer: true,
              finalOutput: true,
              timestamp: 1_735_000_001_000,
              role: 'assistant',
              text: assistantText,
            },
          ],
        };
      }
      return { kind: 'ready', version: 'v1' };
    },
    session: (id: string) => ({
      sessionId: id,
      query: async () => ({ items: [] }),
      mutate: async () => ({}),
      subscribe: () => () => {},
    }),
    pathLabel: (path: unknown) => String(path),
  } as unknown as Host;
}

function Harness() {
  installWorkbenchLocaleCatalog();
  const openedBrowser = signal('');
  const remoteResolves = signal(0);
  const lastResolveUri = signal('');
  const streamCloses = signal(0);
  const reportedErrors = signal(0);
  const hostOpenLinks = signal(0);
  const imageOnlyReads = signal(0);
  const wsOpenLinks = signal(0);
  const wsOpenResolved = signal(0);
  const floatingFocusable = signal(false);
  let failRemoteRemaining = 0;
  let pendingSlowLink: {
    resolve: (value: Awaited<ReturnType<Host['openLink']>>) => void;
    reject: (reason: unknown) => void;
  } | null = null;
  let pendingSlowRead: {
    resolve: (
      value: Awaited<ReturnType<Awaited<ReturnType<Host['readFile']>>['readFile']>>,
    ) => void;
  } | null = null;
  const host = createFixtureHost({
    onOpenBrowser: (url) => openedBrowser.set(url),
    onRemoteResolve: (uri) => {
      lastResolveUri.set(uri);
      remoteResolves.set(remoteResolves() + 1);
    },
    onStreamClose: () => streamCloses.set(streamCloses() + 1),
    onHostOpenLink: () => hostOpenLinks.set(hostOpenLinks() + 1),
    onImageOnlyRead: () => imageOnlyReads.set(imageOnlyReads() + 1),
    failNextRemoteResolve: () => {
      if (failRemoteRemaining > 0) {
        failRemoteRemaining -= 1;
        return true;
      }
      return false;
    },
    setPendingSlowLink: (next) => {
      pendingSlowLink = next;
    },
    setPendingSlowRead: (next) => {
      pendingSlowRead = next;
    },
  });
  const mode = signal<
    'agent' | 'room' | 'details' | 'table' | 'streaming' | 'resource' | 'floating'
  >('agent');
  const conversationVisible = signal(true);
  const docked = signal(true);
  const stageHidden = signal(false);
  const agentImageCount = signal(5);
  const idleTick = signal(0);
  let agentCollectCalls = 0;
  const collectReadout = signal(0);
  const roomMessagesState = signal<AgentRoomMessage[]>(roomMessages);
  const resourceImage = signal<GalleryImage>({
    id: 'disk-img',
    uri: PNGS.userAtt,
    title: 'disk-img.png',
    version: 'v1',
  });
  const resourceViewerOpen = signal(true);
  const terminalToggles = signal(0);
  const sessions = signal([SESSION_ID]);
  const blocked = signal(false);

  const resources = createResources(host, {
    sessions,
    blocked,
    directory: () => '/work/maka',
    report: () => {
      reportedErrors.set(reportedErrors() + 1);
    },
  });
  const floatingWorkspace = signal<WorkspaceViewHandle | null>({
    shown: resources.shown,
    hide: resources.hide,
    close: resources.closePreview,
    focused: resources.focused,
    modalSuppressed: () => resources.imageViewer() !== null,
    openFiles: resources.openFiles,
    openAgentTerminal: resources.openAgentTerminal,
    openImage: resources.openImage,
    openAttachment: resources.openAttachment,
    openLink: async (sid, target, restore, sourceSid) => {
      wsOpenLinks.set(wsOpenLinks() + 1);
      await resources.openLink(sid, target, restore, sourceSid);
    },
    openResolvedFile: (target, restore, focus) => {
      wsOpenResolved.set(wsOpenResolved() + 1);
      resources.openResolvedFile(target, restore, focus);
    },
    attachOpener: resources.attachOpener,
  });
  bindStageShortcuts(
    undefined,
    {
      openPluginStage: resources.openPluginStage,
      toggleTerminal: (sessionId) => {
        terminalToggles.set(terminalToggles() + 1);
        resources.toggleTerminal(sessionId);
      },
    },
    { sessionId: () => SESSION_ID },
  );

  const agentGallery = createBodyImageGallery({
    host,
    canOpen: conversationVisible,
    collectEntries: () => {
      idleTick();
      agentCollectCalls += 1;
      return buildBodyImageDescriptors([
        {
          ownerKey: 'row:u1',
          sessionId: SESSION_ID,
          attachmentsFirst: true,
          attachments: [
            {
              key: 0,
              name: 'user-shot.png',
              mimeType: 'image/png',
              kind: 'image',
              read: {
                sessionId: SESSION_ID,
                offset: 0,
                source: {
                  kind: 'history',
                  through: 1,
                  position: userPosition,
                  attachmentIndex: 0,
                },
              },
            },
          ],
        },
        {
          ownerKey: 'row:a1',
          sessionId: SESSION_ID,
          markdownSegments: extractBodyMarkdownSegmentImages(ASSISTANT_MD, {
            streaming: false,
            interactiveBlocks: true,
          }),
        },
        {
          ownerKey: 'baka:t1:1',
          sessionId: SESSION_ID,
          markdownSegments: extractBodyMarkdownSegmentImages(BAKA_MD, {
            streaming: false,
            interactiveBlocks: true,
            roomInvites: false,
          }),
          attachments: [
            {
              key: 'art-1',
              name: 'artifact-shot.png',
              mimeType: 'image/png',
              kind: 'image',
              read: {
                sessionId: SESSION_ID,
                offset: 0,
                source: { kind: 'artifact', id: 'art-1' },
              },
            },
          ],
        },
      ]).slice(0, agentImageCount());
    },
  });
  effect(() => {
    if (!conversationVisible()) agentGallery.close();
  });

  const detailsGallery = createBodyImageGallery({
    host,
    collectEntries: () =>
      buildBodyImageDescriptors([
        {
          ownerKey: 'row:d1',
          sessionId: SESSION_ID,
          markdownSegments: extractBodyMarkdownSegmentImages(DETAILS_MD, {
            streaming: false,
            interactiveBlocks: true,
          }),
        },
      ]),
  });

  const tableGallery = createBodyImageGallery({
    host,
    collectEntries: () =>
      buildBodyImageDescriptors([
        {
          ownerKey: 'row:tbl1',
          sessionId: SESSION_ID,
          markdownSegments: extractBodyMarkdownSegmentImages(TABLE_MD, {
            streaming: false,
            interactiveBlocks: true,
          }),
        },
      ]),
  });

  const streamingGallery = createBodyImageGallery({
    host,
    collectEntries: () =>
      buildBodyImageDescriptors([
        {
          ownerKey: 'row:str1',
          sessionId: SESSION_ID,
          markdownSegments: extractBodyMarkdownSegmentImages(STREAMING_MD, {
            streaming: true,
            interactiveBlocks: true,
          }),
        },
      ]),
  });

  const roomGallery = createBodyImageGallery({
    host,
    collectEntries: () =>
      buildBodyImageDescriptors(
        roomMessagesState().map((message) => ({
          ownerKey: `room:${message.id}`,
          sessionId: ROOM_ID,
          markdownSegments: extractBodyMarkdownSegmentImages(message.content.text, {
            streaming: false,
            interactiveBlocks: true,
          }),
          attachments: message.content.attachments.map((attachment, index) => ({
            key: index,
            name: attachment.name,
            mimeType: attachment.mimeType,
            kind: attachment.kind,
            read: {
              sessionId: ROOM_ID,
              offset: 0,
              source: { kind: 'room' as const, messageId: message.id, attachmentIndex: index },
            },
          })),
        })),
      ),
  });
  const roomFallbackViewer = signal<ImagePreview | null>(null);
  const previewRoomImage = (image: ImagePreview) => {
    const acquired = image.resolveGallery?.();
    if (acquired) {
      const start = acquired.start;
      acquired.release();
      if (roomGallery.open(start, image.restoreFocus ?? (() => false))) return;
    }
    roomFallbackViewer.set(image);
  };

  fixture.on(
    'set-mode',
    (next: 'agent' | 'room' | 'details' | 'table' | 'streaming' | 'resource' | 'floating') => {
      mode.set(next);
    },
  );
  fixture.on('fail-next-remote-resolves', (count: number) => {
    failRemoteRemaining = count;
  });
  fixture.on('resolve-slow-link', () => {
    const current = pendingSlowLink;
    pendingSlowLink = null;
    current?.resolve({
      kind: 'file',
      path: { absolute: '/work/maka/local-shot.png' },
      title: undefined,
      line: undefined,
      endLine: undefined,
      column: undefined,
    });
  });
  fixture.on('reject-slow-link', () => {
    const current = pendingSlowLink;
    pendingSlowLink = null;
    current?.reject(new Error('slow link failed'));
  });
  fixture.on('settle-slow-disguised', () => {
    const current = pendingSlowRead;
    pendingSlowRead = null;
    current?.resolve({ kind: 'binary', bytes: 18 });
  });
  fixture.on('set-appearance', (payload: { theme: 'dark' | 'light' }) => {
    appearance.chooseTheme(payload.theme);
  });
  fixture.on('set-conversation-visible', (visible: boolean) => {
    conversationVisible.set(visible);
  });
  fixture.on('set-agent-image-count', (count: number) => agentImageCount.set(count));
  fixture.on('set-docked', (value: boolean) => docked.set(value));
  fixture.on('hide-stage', (hidden: boolean) => stageHidden.set(hidden));
  fixture.on('bump-idle-tick', () => {
    idleTick.set(idleTick() + 1);
  });
  fixture.on('sync-collect-count', () => {
    collectReadout.set(agentCollectCalls);
  });
  fixture.on('open-non-gallery-same-uri', () => {
    resources.openImage({
      uri: PNGS.userAtt,
      title: 'user-shot.png',
      source: {
        kind: 'attachment',
        read: {
          sessionId: SESSION_ID,
          offset: 0,
          source: { kind: 'history', through: 1, position: userPosition, attachmentIndex: 0 },
        },
      },
    });
  });
  fixture.on('remove-last-room-message', () => {
    roomMessagesState.set(roomMessagesState().slice(0, -1));
  });
  fixture.on('clear-room-messages', () => {
    roomMessagesState.set([]);
  });
  fixture.on('reset-room-messages', () => {
    roomMessagesState.set(roomMessages);
  });
  fixture.on('open-link', (url: string) => {
    void resources.openLink(SESSION_ID, url, () => false);
  });
  fixture.on('bump-resource-version', () => {
    resourceImage.set({
      id: 'disk-img',
      uri: PNGS.bakaArt,
      title: 'disk-img.png',
      version: 'v2',
    });
  });
  fixture.on('set-resource-desktop-asset', () => {
    resourceImage.set({
      id: 'desktop-asset-img',
      uri: 'asset:/ui-image/desktop-retry-selector',
      title: 'desktop-asset.png',
      version: 'v1',
    });
  });
  fixture.on('open-remote-gallery', () => {
    const galleryImages: readonly GalleryImage[] = [
      {
        id: 'remote-a',
        uri: 'asset:/remote-image/remote-chart',
        title: 'remote-chart.png',
        externalUrl: 'https://cdn.example.com/remote-chart.png',
        hostname: 'cdn.example.com',
      },
      {
        id: 'remote-b',
        uri: 'asset:/remote-image/remote-chart-b',
        title: 'remote-chart-b.png',
        externalUrl: 'https://cdn.example.com/remote-chart-b.png',
        hostname: 'cdn.example.com',
      },
    ];
    resources.openImage({
      uri: 'asset:/remote-image/remote-chart',
      title: 'remote-chart.png',
      source: {
        kind: 'attachment',
        read: {
          sessionId: SESSION_ID,
          offset: 0,
          source: { kind: 'history', through: 1, position: userPosition, attachmentIndex: 0 },
        },
      },
      resolveGallery: () => ({
        start: 'remote-a',
        images: () => galleryImages,
        release: () => {},
      }),
    });
  });

  return (
    <HostProvider value={host}>
      <View style={{ flex: 1, width: '100%', height: '100%', backgroundColor: C.panel }}>
        <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8, paddingHorizontal: 8 }}>
          <Text style={{ fontSize: 10, color: C.inkMuted }}>
            {() => `collects:${collectReadout()}`}
          </Text>
          <Text style={{ fontSize: 10, color: C.inkMuted }}>
            {() => `term-toggles:${terminalToggles()}`}
          </Text>
          <Text style={{ fontSize: 10, color: C.inkMuted }}>
            {() => `opened-browser:${openedBrowser()}`}
          </Text>
          <Text style={{ fontSize: 10, color: C.inkMuted }}>
            {() => `remote-resolves:${remoteResolves()}`}
          </Text>
          <Text style={{ fontSize: 10, color: C.inkMuted }}>
            {() => `last-resolve-uri:${lastResolveUri()}`}
          </Text>
          <Text style={{ fontSize: 10, color: C.inkMuted }}>
            {() => `stream-closes:${streamCloses()}`}
          </Text>
          <Text style={{ fontSize: 10, color: C.inkMuted }}>
            {() => `reported-errors:${reportedErrors()}`}
          </Text>
          <Text style={{ fontSize: 10, color: C.inkMuted }}>
            {() => `floating-focusable:${floatingFocusable()}`}
          </Text>
          <Text style={{ fontSize: 10, color: C.inkMuted }}>
            {() => `ws-open-resolved:${wsOpenResolved()}`}
          </Text>
          <Text style={{ fontSize: 10, color: C.inkMuted }}>
            {() => `ws-open-link:${wsOpenLinks()}`}
          </Text>
          <Text style={{ fontSize: 10, color: C.inkMuted }}>
            {() => `host-open-link:${hostOpenLinks()}`}
          </Text>
          <Text style={{ fontSize: 10, color: C.inkMuted }}>
            {() => `image-only-reads:${imageOnlyReads()}`}
          </Text>
        </View>
        <If when={mode() === 'agent'}>
          <BodyImageGalleryProvider value={agentGallery}>
            <View style={{ flex: 1, flexDirection: 'row', minHeight: 0 }}>
              <If when={conversationVisible()}>
                <Scroll style={{ flex: 1, minWidth: 0 }}>
                  <View style={{ padding: 20, gap: 16 }}>
                    <HistoryAttachments
                      sessionId={SESSION_ID}
                      through={1}
                      position={userPosition}
                      galleryOwner={() => 'row:u1'}
                      attachments={userAttachments}
                      preview={resources.openImage}
                      userScroll={() => {}}
                    />
                    <View style={{ flexShrink: 0, minHeight: 620 }}>
                      <MarkdownBody
                        sessionId={SESSION_ID}
                        row={() => assistantRow}
                        sourceId="a1"
                        galleryOwner={() => 'row:a1'}
                        virtualized={false}
                        openLink={async () => {}}
                        userScroll={() => {}}
                      />
                    </View>
                    <BakaReply
                      sessionId={SESSION_ID}
                      messages={() => bakaMessages}
                      galleryOwner={(seq) => `baka:t1:${seq}`}
                      previewImage={resources.openImage}
                      openLink={async () => {}}
                      userScroll={() => {}}
                    />
                  </View>
                </Scroll>
              </If>
              <If when={resources.shown() && (docked() || !resources.imageViewer())}>
                <View
                  style={{
                    width: 420,
                    minHeight: 0,
                    borderLeftWidth: lineWidth(),
                    borderLeftColor: C.lineSoft,
                  }}
                >
                  <ResourcePane
                    resources={resources}
                    compact
                    docked={docked()}
                    hidden={stageHidden()}
                  />
                </View>
              </If>
            </View>
            <If when={conversationVisible() && agentGallery.viewing() !== null}>
              <ImageViewer
                images={agentGallery.images}
                start={agentGallery.viewing()!.id}
                close={agentGallery.close}
              />
            </If>
            <Each
              of={resources.imageViewer() ? [resources.imageViewer()!] : []}
              key={(viewer) => viewer}
            >
              {(viewer) => {
                const current = viewer();
                return (
                  <ImageViewer
                    images={current.gallery ? current.gallery.images : [current.image]}
                    start={current.start}
                    selection={current.selection}
                    onDismiss={current.dismiss}
                    close={current.close}
                  />
                );
              }}
            </Each>
          </BodyImageGalleryProvider>
        </If>

        <If when={mode() === 'details'}>
          <BodyImageGalleryProvider value={detailsGallery}>
            <Scroll style={{ flex: 1, minHeight: 0 }}>
              <View style={{ padding: 20 }}>
                <MarkdownBody
                  sessionId={SESSION_ID}
                  row={() => detailsRow}
                  sourceId="d1"
                  galleryOwner={() => 'row:d1'}
                  openLink={async () => {}}
                  userScroll={() => {}}
                />
              </View>
            </Scroll>
            <If when={detailsGallery.viewing() !== null}>
              <ImageViewer
                images={detailsGallery.images}
                start={detailsGallery.viewing()!.id}
                close={detailsGallery.close}
              />
            </If>
          </BodyImageGalleryProvider>
        </If>

        <If when={mode() === 'table'}>
          <BodyImageGalleryProvider value={tableGallery}>
            <Scroll style={{ flex: 1, minHeight: 0 }}>
              <View style={{ padding: 20 }}>
                <MarkdownBody
                  sessionId={SESSION_ID}
                  row={() => tableRow}
                  sourceId="tbl1"
                  galleryOwner={() => 'row:tbl1'}
                  openLink={async () => {}}
                  userScroll={() => {}}
                />
              </View>
            </Scroll>
            <If when={tableGallery.viewing() !== null}>
              <ImageViewer
                images={tableGallery.images}
                start={tableGallery.viewing()!.id}
                close={tableGallery.close}
              />
            </If>
          </BodyImageGalleryProvider>
        </If>

        <If when={mode() === 'streaming'}>
          <BodyImageGalleryProvider value={streamingGallery}>
            <Scroll style={{ flex: 1, minHeight: 0 }}>
              <View style={{ padding: 20 }}>
                <MarkdownBody
                  sessionId={SESSION_ID}
                  row={() => streamingRow}
                  sourceId="str1"
                  galleryOwner={() => 'row:str1'}
                  openLink={async () => {}}
                  userScroll={() => {}}
                />
              </View>
            </Scroll>
            <If when={streamingGallery.viewing() !== null}>
              <ImageViewer
                images={streamingGallery.images}
                start={streamingGallery.viewing()!.id}
                close={streamingGallery.close}
              />
            </If>
          </BodyImageGalleryProvider>
        </If>

        <If when={mode() === 'floating'}>
          <View style={{ flex: 1, minHeight: 0, padding: 12 }}>
            <SessionSurface
              host={host}
              workspace={floatingWorkspace}
              input={{
                chrome: 'floating',
                target: { kind: 'session', sessionId: SESSION_ID },
                open: () => true,
                editNote: async () => null,
                engage: () => {},
                onViewerOpenChange: (next) => floatingFocusable.set(next),
              }}
            />
          </View>
        </If>

        <If when={mode() === 'resource'}>
          <If when={resourceViewerOpen()}>
            <ImageViewer
              images={() => [resourceImage()]}
              close={() => resourceViewerOpen.set(false)}
            />
          </If>
        </If>

        <If when={mode() === 'room'}>
          <BodyImageGalleryProvider value={roomGallery}>
            <Scroll style={{ flex: 1, minHeight: 0 }}>
              <View style={{ padding: 20, gap: 12 }}>
                <Each of={roomMessagesState()} key={(m) => m.id}>
                  {(msg, index) => (
                    <RoomMessageRow
                      sessionId={ROOM_ID}
                      through={() => 2}
                      message={msg}
                      isFirst={() => index() === 0}
                      isContinuation={() => false}
                      showDateDivider={() => false}
                      dayLabel={() => ({ kind: 'today' as const })}
                      isLive={() => false}
                      isHighlighted={() => false}
                      highlightTick={() => 0}
                      isEditing={() => false}
                      editDraft={() => ''}
                      setEditDraft={() => {}}
                      inspecting={() => null}
                      repliedMessage={() => undefined}
                      name={(id) => (id === 'agent-1' ? 'Architect' : 'You')}
                      burstFor={() => 0}
                      onReply={() => {}}
                      onJump={() => {}}
                      onReact={() => {}}
                      onTogglePin={() => {}}
                      onStartEdit={() => {}}
                      onSaveEdit={() => {}}
                      onCancelEdit={() => {}}
                      onDelete={() => {}}
                      onOpenAgent={() => {}}
                      onOpenLink={async () => {}}
                      onPreviewImage={previewRoomImage}
                      galleryOwner={() => `room:${msg().id}`}
                      onUserScroll={() => {}}
                    />
                  )}
                </Each>
              </View>
            </Scroll>
            <If when={roomGallery.viewing() !== null}>
              <ImageViewer
                images={roomGallery.images}
                start={roomGallery.viewing()!.id}
                close={roomGallery.close}
              />
            </If>
            <If when={roomFallbackViewer() !== null}>
              <ImageViewer
                images={[{ ...roomFallbackViewer()!, title: 'Message attachments' }]}
                close={() => {
                  const prev = roomFallbackViewer();
                  roomFallbackViewer.set(null);
                  prev?.restoreFocus?.();
                }}
              />
            </If>
          </BodyImageGalleryProvider>
        </If>
      </View>
    </HostProvider>
  );
}

mount(() => <Harness />);
