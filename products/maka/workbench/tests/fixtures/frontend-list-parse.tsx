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

import {
  cleanup,
  computed,
  effect,
  List,
  mount,
  signal,
  Text,
  untracked,
  View,
  type ListRef,
} from 'nsh';
import { TextView, type TextViewRef } from 'nsh/base';
import type {
  AgentHistoryAttachment,
  AgentSession,
  ResourceUpdate,
} from '../../../../../packages/plugin-sdk/src/index.js';
import type { Row } from '../../app/history';
import { HostProvider, type Host } from '../../app/host';
import { MessageTextView } from '../../app/LinkContextMenu';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { MessageRow } from '../../app/MessageRow';
import type { MessageSelection } from '../../app/messageSelection';
import { RoomComposer, type RoomComposerHandle } from '../../app/RoomComposer';
import { AgentTerminals } from '../../app/Terminals';
import type { TerminalsModel } from '../../app/terminalState';
import { createTurnToc, type BindTextViewToc } from '../../app/turnToc';
import { Button } from '@maka-agent/ui';

const makeTerminalRow = (ref: string, cmd: string, status: ResourceUpdate['result']['status']) => {
  const entry = signal<ResourceUpdate>({
    sessionId: 's1',
    ownership: { kind: 'local' },
    correlation: {},
    visibility: 'model',
    initiator: 'agent',
    result: {
      ref,
      kind: 'shell_run',
      mode: 'pty',
      status,
      cwd: '/work/maka',
      cmd,
      startedAt: 1,
      updatedAt: 1,
      revision: 1,
    },
  });
  return { ref, value: entry };
};

const makeRow = (
  key: string,
  role: Row['role'],
  text: string,
  attachments: AgentHistoryAttachment[] = [],
): Row => ({
  key,
  messageId: key,
  field: 'body',
  role,
  text,
  prefix: true,
  finalOutput: role === 'assistant',
  position: { kind: 'live', sequence: 1, fact: key, itemIndex: 0 },
  attachments,
});

mount(() => {
  installWorkbenchLocaleCatalog();

  let parseCalls = 0;
  const originalParse = TextView.parse;
  const parseCount = signal(0);
  const patchedTextView = TextView as unknown as {
    parse: typeof TextView.parse;
  };
  patchedTextView.parse = ((...args: Parameters<typeof TextView.parse>) => {
    parseCalls += 1;
    parseCount.set(parseCalls);
    return originalParse(...args);
  }) as typeof TextView.parse;

  const reserveCalls = signal(0);
  const flushStatus = signal('idle');
  let failComposerHandle: RoomComposerHandle | null = null;

  const sendLeaveStatus = signal('idle');
  let sendComposerHandle: RoomComposerHandle | null = null;
  let sendRevision = 1;
  let sendText = '';
  let sendReservedRevision = 0;
  let sendConfirmed = false;
  let releaseReserve: (() => void) | null = null;

  const failClientStub = {
    loadDraft: async () => ({
      revision: 1,
      text: 'stale old draft',
      attachments: [],
      mentions: [],
      replyTo: null,
    }),
    saveDraft: async () => {
      throw new Error('disk full');
    },
    reserveSend: async () => {
      reserveCalls.set(reserveCalls() + 1);
      return 'op_should_not_run';
    },
    pending: async () => [],
    watchUploads: () => {
      let first = true;
      return {
        next: async () => {
          if (!first) return new Promise<never>(() => {});
          first = false;
          return [];
        },
        close: () => {},
      };
    },
  };

  const sendClientStub = {
    loadDraft: async () => ({
      revision: sendRevision,
      text: sendText,
      attachments: [],
      mentions: [],
      replyTo: null,
    }),
    saveDraft: async (rev: number, edit: { text?: string }) => {
      sendRevision = rev + 1;
      sendText = edit.text ?? '';
      return {
        revision: sendRevision,
        text: sendText,
        attachments: [],
        mentions: [],
        replyTo: null,
      };
    },
    reserveSend: async (rev: number) => {
      sendReservedRevision = rev;
      await new Promise<void>((resolve) => {
        releaseReserve = resolve;
      });
      sendRevision += 1;
      sendText = '';
      return 'op_host_send_1';
    },
    confirmSend: async () => {
      sendConfirmed = true;
      return {
        operationId: 'op_host_send_1',
        reply: {
          receipt: {
            kind: 'recorded',
            outcome: { kind: 'returned', result: { kind: 'success', value: { kind: 'posted' } } },
          },
        },
      };
    },
    pending: async () => [],
    watchUploads: () => {
      let first = true;
      return {
        next: async () => {
          if (!first) return new Promise<never>(() => {});
          first = false;
          return [];
        },
        close: () => {},
      };
    },
  };

  const host = {
    localFolderPicker: true,
    openWorkspaceFile: async () => {},
    revealWorkspaceFile: async () => {},
    session: (id: string) => (id === 'room-send-leave' ? sendClientStub : failClientStub),
    query: async (_endpoint: string, method: string) => {
      if (method === 'roles') return { revision: 0, roles: [], writableLocations: [] };
      return {};
    },
    command: async () => ({}),
    subscribe: () => () => {},
  } as unknown as Host;

  const markdown = signal(
    'Open [report](./docs/report.md) or [site](https://example.org) locally.',
  );

  const runningCmds = signal([
    makeTerminalRow('run-1', 'cargo test --workspace', 'running'),
    makeTerminalRow('run-2', 'cargo clippy', 'running'),
  ]);
  const finishedCmds = signal([makeTerminalRow('done-1', 'cargo fmt --check', 'completed')]);
  const openedTerminal = signal('none');

  const terminalModel = {
    error: () => '',
    loading: () => false,
    refresh: () => {},
  } as unknown as TerminalsModel;

  let latestSelection: MessageSelection | null = null;
  let listRef: ListRef | undefined;
  const rows = signal<Row[]>([
    makeRow('m-1', 'assistant', '# Shared Heading\n\nFirst assistant reply'),
    makeRow('m-2', 'user', 'First user message', [
      {
        kind: 'pdf',
        name: 'alpha-spec.pdf',
        mimeType: 'application/pdf',
        bytes: 1024,
      },
    ]),
    makeRow('m-2b', 'user', 'Second user message'),
  ]);

  const tocBindCounts = new Map<string, number>();
  const scrollTick = signal(0);
  const textViewMounts = signal(0);
  const tocJumpStatus = signal('idle');
  const turnToc = createTurnToc({
    enabled: () => true,
    listRef: () => listRef,
    listWidth: () => 720,
    viewportHeight: () => 220,
    railInset: () => 0,
    leftRailInset: () => 0,
    atBottom: () => false,
    isTerminal: () => false,
    rowTurnKey: (rowKey) =>
      rows().some((row) => row.key === rowKey && row.role === 'assistant')
        ? 'turn:' + rowKey
        : null,
    turnOutputRowKeys: (turnKey) => [turnKey.slice('turn:'.length)],
    rowOutputSources: (rowKey) => {
      const found = rows().find((row) => row.key === rowKey);
      return found ? [{ keyPrefix: '', text: found.text, streaming: false }] : [];
    },
    scrollToRow: () => true,
    onBeforeJump: () => {},
  });

  effect(() => {
    turnToc.onVisibleRowsChange(rows().map((row) => row.key));
  });

  const tocSummary = computed(() => {
    const first = rows()[0];
    if (!first) return 'toc:none';
    const items = turnToc.itemsForTurn('turn:' + first.key);
    const binds = tocBindCounts.get(first.key) ?? 0;
    return 'toc:' + first.key + ':binds=' + binds + ':' + items.map((item) => item.title).join(',');
  });

  return (
    <HostProvider value={host}>
      <View style={{ padding: 10, gap: 6, width: 740, height: 740 }}>
        <View style={{ flexDirection: 'row', gap: 10, flexWrap: 'wrap' }}>
          <Text testID="parse-count">{'parseCalls:' + parseCount()}</Text>
          <Text testID="opened-terminal">{'opened:' + openedTerminal()}</Text>
          <Text testID="toc-status">{tocSummary()}</Text>
          <Text testID="tv-mounts">{'tvMounts:' + textViewMounts() + ':tick=' + scrollTick()}</Text>
          <Text testID="toc-jump-status">{'tocJump:' + tocJumpStatus()}</Text>
          <Text testID="room-flush-status">
            {'roomFlush:' + flushStatus() + ':reserves=' + reserveCalls()}
          </Text>
          <Text testID="send-leave-status">{'sendLeave:' + sendLeaveStatus()}</Text>
        </View>
        <View style={{ flexDirection: 'row', gap: 6, flexWrap: 'wrap' }}>
          <Button
            testID="btn-swap-markdown"
            onPress={() =>
              markdown.set(
                'Check [script](./scripts/ci.mjs) and [docs](https://maka.apache.org) with zero AST reparse.',
              )
            }
          >
            <Text>Swap markdown</Text>
          </Button>
          <Button
            testID="btn-finish-running"
            onPress={() => {
              runningCmds.set([]);
              finishedCmds.set([
                makeTerminalRow('run-1', 'cargo test --workspace', 'completed'),
                makeTerminalRow('done-1', 'cargo fmt --check', 'completed'),
              ]);
            }}
          >
            <Text>Finish running</Text>
          </Button>
          <Button
            testID="btn-restore-running"
            onPress={() => {
              runningCmds.set([makeTerminalRow('run-3', 'cargo build --release', 'running')]);
            }}
          >
            <Text>Restore running</Text>
          </Button>
          <Button
            testID="btn-select-text"
            onPress={() => {
              latestSelection?.set('Selected passage', 'body', {
                pageBounds: { origin: { x: 16, y: 24 }, size: { width: 120, height: 18 } },
                dragging: false,
              });
            }}
          >
            <Text>Select text</Text>
          </Button>
          <Button
            testID="btn-scroll-tick"
            onPress={() => {
              scrollTick.set(scrollTick() + 1);
            }}
          >
            <Text>Scroll tick</Text>
          </Button>
          <Button
            testID="btn-stream-same-key"
            onPress={() => {
              rows.set([
                makeRow('m-1', 'assistant', '# Shared Heading\n\nFirst assistant reply streamed'),
                makeRow('m-2', 'user', 'First user message', [
                  {
                    kind: 'pdf',
                    name: 'alpha-spec.pdf',
                    mimeType: 'application/pdf',
                    bytes: 1024,
                  },
                ]),
                makeRow('m-2b', 'user', 'Second user message'),
              ]);
            }}
          >
            <Text>Stream same key</Text>
          </Button>
          <Button
            testID="btn-toc-jump"
            onPress={() => {
              const firstKey = rows()[0]?.key ?? '';
              const turnKey = 'turn:' + firstKey;
              const items = turnToc.itemsForTurn(turnKey);
              const target = items[0];
              if (!target) {
                tocJumpStatus.set('missing:' + firstKey);
                return;
              }
              tocJumpStatus.set('jumping:' + firstKey);
              turnToc.jumpTo(target.id, turnKey);
            }}
          >
            <Text>Jump TOC</Text>
          </Button>
          <Button
            testID="btn-swap-same-heading"
            onPress={() => {
              rows.set([
                makeRow('m-3', 'assistant', '# Shared Heading\n\nRecycled same heading reply'),
                makeRow('m-4', 'user', 'Recycled user message', [
                  {
                    kind: 'doc',
                    name: 'beta-notes.txt',
                    mimeType: 'text/plain',
                    bytes: 256,
                  },
                ]),
                makeRow('m-5', 'failure', 'Model request timed out'),
              ]);
            }}
          >
            <Text>Swap same heading</Text>
          </Button>
          <Button
            testID="btn-swap-diff-heading"
            onPress={() => {
              rows.set([
                makeRow('m-6', 'assistant', '# Beta Recycled Heading\n\nRecycled diff heading'),
                makeRow('m-4', 'user', 'Recycled user message', [
                  {
                    kind: 'doc',
                    name: 'beta-notes.txt',
                    mimeType: 'text/plain',
                    bytes: 256,
                  },
                ]),
                makeRow('m-5', 'failure', 'Model request timed out'),
              ]);
            }}
          >
            <Text>Swap diff heading</Text>
          </Button>
          <Button
            testID="btn-room-edit-flush"
            onPress={() => {
              failComposerHandle?.deliverPrompt({ text: 'new edited draft', mode: 'insert' });
              void failComposerHandle
                ?.flush()
                .then(() => flushStatus.set('resolved'))
                .catch(() => flushStatus.set('rejected'));
            }}
          >
            <Text>Edit and flush room</Text>
          </Button>
          <Button
            testID="btn-room-stage-send"
            onPress={() => {
              sendComposerHandle?.deliverPrompt({ text: 'hello room send', mode: 'insert' });
            }}
          >
            <Text>Stage send</Text>
          </Button>
          <Button
            testID="btn-room-send-leave"
            onPress={() => {
              sendLeaveStatus.set('waiting');
              void sendComposerHandle?.flushForLeave().then(() => {
                sendLeaveStatus.set(
                  'done:rev=' + sendReservedRevision + ':confirmed=' + String(sendConfirmed),
                );
              });
            }}
          >
            <Text>Leave during send</Text>
          </Button>
          <Button
            testID="btn-room-release-send"
            onPress={() => {
              releaseReserve?.();
              releaseReserve = null;
            }}
          >
            <Text>Release send</Text>
          </Button>
        </View>

        <View style={{ flexDirection: 'row', gap: 16, alignItems: 'center' }}>
          <MessageTextView
            testID="disk-link-only"
            sessionId="s1"
            markdown="[report](./docs/report.md)"
            selectable
            onLinkPress={async () => {}}
            style={{ minHeight: 22 }}
          />
          <MessageTextView
            testID="web-link-only"
            sessionId="s1"
            markdown="[site](https://example.org)"
            selectable
            onLinkPress={async () => {}}
            style={{ minHeight: 22 }}
          />
          <MessageTextView
            testID="disk-link-markdown"
            sessionId="s1"
            markdown={markdown()}
            selectable
            onLinkPress={async () => {}}
            style={{ minHeight: 22, flex: 1 }}
          />
        </View>

        <View style={{ height: 96 }}>
          <AgentTerminals
            model={terminalModel}
            running={runningCmds()}
            finished={finishedCmds()}
            open={(entry) => openedTerminal.set(entry.result.cmd ?? entry.result.ref)}
          />
        </View>

        <List
          ref={(node) => {
            listRef = node ?? undefined;
          }}
          each={rows()}
          keyExtractor={(row) => row.key}
          estimatedItemSize={64}
          style={{ flex: 1, minHeight: 150 }}
        >
          {(row) => {
            const rowKey = computed(() => row().key);
            const rowRole = computed(() => row().role);
            const tocRow = computed(() => {
              if (rowRole() !== 'assistant') return null;
              const key = rowKey();
              const bound = turnToc.bindRow(key);
              cleanup(() => bound.dispose());
              const wrapped: BindTextViewToc = (partKey, order) => {
                tocBindCounts.set(key, (tocBindCounts.get(key) ?? 0) + 1);
                const inner = bound.bindTextView(partKey, order);
                return {
                  ...inner,
                  onRef(node) {
                    if (!node) {
                      inner.onRef(null);
                      return;
                    }
                    textViewMounts.set(untracked(textViewMounts) + 1);
                    const wrappedRef: TextViewRef = new Proxy(node, {
                      get(target, prop, receiver) {
                        if (prop === 'scrollToBlock') {
                          return (...args: Parameters<TextViewRef['scrollToBlock']>) =>
                            target.scrollToBlock(...args).then((ok) => {
                              const first = turnToc.itemsForTurn('turn:' + key)[0];
                              tocJumpStatus.set(
                                'ok=' + String(ok) + ':' + key + ':' + (first?.title ?? ''),
                              );
                              return ok;
                            });
                        }
                        const value = Reflect.get(target, prop, receiver);
                        return typeof value === 'function' ? value.bind(target) : value;
                      },
                    });
                    inner.onRef(wrappedRef);
                  },
                };
              };
              return { bound, wrapped };
            });
            return (
              <View
                ref={(node) => {
                  tocRow()?.bound.onRef(node);
                }}
              >
                <MessageRow
                  item={row}
                  ownerKey={() => rowKey()}
                  sessionId="s1"
                  through={() => 1}
                  bindToc={tocRow()?.wrapped}
                  scrollTick={scrollTick}
                  finalActions={(_row, _ownerKey, _menu, selection) => {
                    latestSelection = selection ?? null;
                    return (
                      <Text testID="selection-status">
                        {'selection:' +
                          (selection?.current() ?? 'none') +
                          ':floating=' +
                          (selection?.floating() ? 'open' : 'closed')}
                      </Text>
                    );
                  }}
                  previewImage={() => {}}
                  openAttachment={() => {}}
                  toolMaxHeight={() => 200}
                  userScroll={() => {}}
                  openLink={async () => {}}
                />
              </View>
            );
          }}
        </List>

        <View testID="composer-fail-box">
          <RoomComposer
            sessionId="room-fail-closed"
            members={() => []}
            name={(id) => id}
            resolveNames={async () => {}}
            message={() => undefined}
            searchSessions={async (): Promise<AgentSession[]> => []}
            openAgent={() => {}}
            posted={async () => {}}
            preview={() => {}}
            attach={(handle) => {
              failComposerHandle = handle;
            }}
          />
        </View>

        <View testID="composer-send-box">
          <RoomComposer
            sessionId="room-send-leave"
            members={() => []}
            name={(id) => id}
            resolveNames={async () => {}}
            message={() => undefined}
            searchSessions={async (): Promise<AgentSession[]> => []}
            openAgent={() => {}}
            posted={async () => {}}
            preview={() => {}}
            attach={(handle) => {
              sendComposerHandle = handle;
            }}
          />
        </View>
      </View>
    </HostProvider>
  );
});
