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

import { mount, signal, Text, View } from 'nsh';
import { Button } from '@maka-agent/ui';
import { formatMessage } from '../../../../../packages/plugin-sdk/src/index.js';
import { createCurrentFile, CurrentFile, type CurrentFileModel } from '../../app/CurrentFile';
import type { Host } from '../../app/host';
import { registerWorkbenchLocaleRuntime } from '../../app/locale';
import { bytesToBase64 } from '../../app/viewers/pdfTransport';
import en from '../../locales/en.json' with { type: 'json' };

const messages = en as Record<string, string>;
registerWorkbenchLocaleRuntime((locale, key, values) =>
  formatMessage(messages[key] ?? key, locale, values),
);

const SAMPLE_PDF_HEADER = bytesToBase64(
  new TextEncoder().encode('%PDF-1.7\n1 0 obj\n<<>>\nendobj\n'),
);
const LARGE_PDF_BYTES = 1572864; // 1.50 MiB

function makeMockHost(opts: {
  totalBytes: number;
  version: () => string;
  absent?: boolean;
  viewerUrlFailCount?: number;
  consumeNextRangeError?: () => string | null;
  registerWatchReject?: (rejecter: ((err: Error) => void) | null) => void;
  registerDirectoryHint: (notify: (() => void) | null) => void;
  onRangeRead: () => void;
  onFullReadCalled: () => void;
  onOpenExternal: () => void;
  onViewerUrlCalled: () => void;
}): Host {
  let remainingViewerFailures = opts.viewerUrlFailCount ?? 0;
  return {
    localFolderPicker: true,
    readFile: async () => {
      opts.onFullReadCalled();
      throw new Error('host.readFile must not be called for .pdf files');
    },
    query: async (_endpoint: string, method: string, input: { offset: number; limit: number }) => {
      if (method !== 'readFileRange') {
        throw new Error(`Unexpected query method: ${method}`);
      }
      opts.onRangeRead();
      const nextErr = opts.consumeNextRangeError?.();
      if (nextErr) throw new Error(nextErr);
      if (opts.absent) return { kind: 'absent' };
      const bytesRead = Math.min(opts.totalBytes, input.limit);
      return {
        kind: 'ready',
        dataBase64: opts.totalBytes > 0 ? SAMPLE_PDF_HEADER : '',
        offset: input.offset,
        bytesRead,
        totalBytes: opts.totalBytes,
        eof: input.offset + bytesRead >= opts.totalBytes,
        version: opts.version(),
        mimeType: 'application/pdf',
      };
    },
    subscribe: async (_endpoint: string, method: string) => {
      if (method !== 'watchFiles') {
        throw new Error(`Unexpected subscribe method: ${method}`);
      }
      let emittedReady = false;
      let closed = false;
      let resolvePending: ((value: null) => void) | null = null;
      let rejectPending: ((err: Error) => void) | null = null;
      return {
        next: async () => {
          if (closed) return null;
          if (!emittedReady) {
            emittedReady = true;
            return { kind: 'ready' };
          }
          return new Promise<{ kind: 'changed' } | null>((resolve, reject) => {
            resolvePending = resolve;
            rejectPending = reject;
            opts.registerDirectoryHint(() => resolve({ kind: 'changed' }));
            opts.registerWatchReject?.((err) => {
              const r = rejectPending;
              rejectPending = null;
              resolvePending = null;
              r?.(err);
            });
          });
        },
        close: async () => {
          closed = true;
          opts.registerDirectoryHint(null);
          opts.registerWatchReject?.(null);
          resolvePending?.(null);
          resolvePending = null;
          rejectPending = null;
        },
      };
    },
    revealWorkspaceFile: async () => {},
    openWorkspaceFile: async () => {
      opts.onOpenExternal();
    },
    pdfViewerUrl: async () => {
      opts.onViewerUrlCalled();
      if (remainingViewerFailures > 0) {
        remainingViewerFailures -= 1;
        throw new Error('Viewer runtime unavailable');
      }
      return 'http://127.0.0.1:1/v/test-token/index.html';
    },
  } as unknown as Host;
}

function makePdfModel(
  title: string,
  opts: {
    totalBytes: number;
    absent?: boolean;
    externalAbsolutePath?: string;
    viewerUrlFailCount?: number;
    onRangeRead: () => void;
    onFullReadCalled: () => void;
    onOpenExternal: () => void;
    onViewerUrlCalled: () => void;
  },
): {
  model: CurrentFileModel;
  markStale: () => void;
  replaceFile: () => void;
  failNextRangeRead: () => void;
  failWatch: () => void;
} {
  const versionCounter = signal(1);
  const staleOverride = signal(false);
  let nextRangeError: string | null = null;
  let rejectWatch: ((err: Error) => void) | null = null;
  let directoryHint: (() => void) | null = null;
  const host = makeMockHost({
    totalBytes: opts.totalBytes,
    version: () => `v${versionCounter()}`,
    absent: opts.absent,
    viewerUrlFailCount: opts.viewerUrlFailCount,
    consumeNextRangeError: () => {
      const err = nextRangeError;
      nextRangeError = null;
      return err;
    },
    registerWatchReject: (fn) => {
      rejectWatch = fn;
    },
    registerDirectoryHint: (fn) => {
      directoryHint = fn;
    },
    onRangeRead: opts.onRangeRead,
    onFullReadCalled: opts.onFullReadCalled,
    onOpenExternal: opts.onOpenExternal,
    onViewerUrlCalled: opts.onViewerUrlCalled,
  });
  const base = createCurrentFile(host, {
    sessionId: 'session-pdf',
    path: opts.externalAbsolutePath
      ? { absolute: opts.externalAbsolutePath }
      : { bytesBase64: bytesToBase64(new TextEncoder().encode(title)) },
    parent: null,
    title,
  });
  base.activate();
  const model: CurrentFileModel = {
    ...base,
    stale: () => base.stale() || staleOverride(),
    refresh() {
      staleOverride.set(false);
      versionCounter.set(versionCounter() + 1);
      base.refresh();
      directoryHint?.();
    },
  };
  return {
    model,
    replaceFile: () => versionCounter.set(versionCounter() + 1),
    markStale() {
      staleOverride.set(true);
    },
    failNextRangeRead() {
      nextRangeError = 'Disk read failed';
    },
    failWatch() {
      rejectWatch?.(new Error('Watcher disconnected'));
    },
  };
}

function Harness() {
  const rangeReads = signal(0);
  const fullReads = signal(0);
  const externalOpens = signal(0);
  const viewerUrlCalls = signal(0);
  const closed = signal(false);
  const room = signal(false);
  const receipt = signal('Idle');

  const callbacks = {
    onRangeRead: () => {},
    onFullReadCalled: () => fullReads.set(fullReads() + 1),
    onOpenExternal: () => externalOpens.set(externalOpens() + 1),
    onViewerUrlCalled: () => viewerUrlCalls.set(viewerUrlCalls() + 1),
  };

  const primary = makePdfModel('report.pdf', {
    totalBytes: LARGE_PDF_BYTES,
    ...callbacks,
    onRangeRead: () => rangeReads.set(rangeReads() + 1),
  });
  const external = makePdfModel('manual.pdf', {
    totalBytes: 8192,
    externalAbsolutePath: '/tmp/shared/manual.pdf',
    ...callbacks,
  });
  const empty = makePdfModel('empty.pdf', {
    totalBytes: 0,
    ...callbacks,
  });
  const brokenRuntime = makePdfModel('broken.pdf', {
    totalBytes: 4096,
    viewerUrlFailCount: 1,
    ...callbacks,
  });
  const absent = makePdfModel('missing.pdf', {
    totalBytes: 0,
    absent: true,
    ...callbacks,
  });

  const active = signal(primary);

  return (
    <View style={{ flex: 1, padding: 8, gap: 8 }}>
      <View style={{ flexDirection: 'row', gap: 6, flexWrap: 'wrap' }}>
        <Text>{() => `rangeReads=${rangeReads()}`}</Text>
        <Text>{() => `fullReads=${fullReads()}`}</Text>
        <Text>{() => `externalOpens=${externalOpens()}`}</Text>
        <Text>{() => `viewerUrlCalls=${viewerUrlCalls()}`}</Text>
        <Text>{receipt()}</Text>
        <Button onPress={() => room.set(!room())}>
          <Text>Room</Text>
        </Button>
        <Button onPress={() => active().replaceFile()}>
          <Text>Replace File</Text>
        </Button>
        <Button onPress={() => active().failNextRangeRead()}>
          <Text>Fail Next Read</Text>
        </Button>
        <Button accessibilityLabel="Mark Stale" onPress={() => active().markStale()}>
          <Text>Mark Stale</Text>
        </Button>
        <Button
          accessibilityLabel="Fail Next Reload"
          onPress={() => {
            active().failNextRangeRead();
            active().markStale();
          }}
        >
          <Text>Fail Next Reload</Text>
        </Button>
        <Button accessibilityLabel="Fail Watch" onPress={() => active().failWatch()}>
          <Text>Fail Watch</Text>
        </Button>
        <Button
          accessibilityLabel="Open External PDF"
          onPress={() => {
            closed.set(false);
            active.set(external);
          }}
        >
          <Text>Open External PDF</Text>
        </Button>
        <Button
          accessibilityLabel="Open Empty PDF"
          onPress={() => {
            closed.set(false);
            active.set(empty);
          }}
        >
          <Text>Open Empty PDF</Text>
        </Button>
        <Button
          accessibilityLabel="Open Broken Runtime PDF"
          onPress={() => {
            closed.set(false);
            active.set(brokenRuntime);
          }}
        >
          <Text>Open Broken Runtime PDF</Text>
        </Button>
        <Button
          accessibilityLabel="Open Missing PDF"
          onPress={() => {
            closed.set(false);
            active.set(absent);
          }}
        >
          <Text>Open Missing PDF</Text>
        </Button>
        <Button onPress={() => closed.set(!closed())}>
          <Text>Toggle Viewer Mount</Text>
        </Button>
        <Button
          accessibilityLabel="Close Stage"
          onPress={() => {
            active().model.dispose();
            closed.set(true);
          }}
        >
          <Text>Close Stage</Text>
        </Button>
      </View>
      <If when={!closed()} else={<Text>Stage Closed</Text>}>
        <Each of={[active()]} key={(item) => item.model.target.title}>
          {(item) => (
            <CurrentFile
              model={item().model}
              openImageViewer={() => {}}
              onAsk={(quote) => {
                receipt.set('File ' + quote.text);
                return true;
              }}
              selectionAsk={{
                mode: () => (room() ? 'roomDraft' : 'send'),
                deliver(quote, text, action) {
                  receipt.set([action, text, quote.label, quote.text].join(' / '));
                  return true;
                },
              }}
            />
          )}
        </Each>
      </If>
    </View>
  );
}

mount(() => <Harness />);
