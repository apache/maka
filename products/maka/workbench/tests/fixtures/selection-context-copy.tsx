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
  effect,
  keymap,
  mount,
  signal,
  Text,
  View,
  type InputRef,
  type JSX,
  type ViewRef,
} from 'nsh';
import { Input } from 'nsh/base';
import type { AgentRoomMessage, QuoteRef } from '../../../../../packages/plugin-sdk/src/index.js';
import { UiError } from '../../app/text';
import { HostProvider, type Host } from '../../app/host';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { MessageRow } from '../../app/MessageRow';
import { MessageQuotes } from '../../app/MessageQuotes';
import { FinalActions } from '../../app/FinalActions';
import { RoomMessageRow } from '../../app/RoomMessageRow';
import { BakaReply } from '../../app/BakaReply';
import { SideNotes } from '../../app/SideQuestionCard';
import { isRunningQuote } from '../../app/sideQuestionAnchors';
import { DraftQuotes } from '../../../../../plugins/agent/composer/ui/DraftQuotes';
import { ConversationSelectionBar } from '../../../../../plugins/agent/conversations/ui/ForwardMessagesDialog';
import { appendDistinctDraftQuotes } from '../../../../../plugins/agent/conversations/ui/sendReceipt';
import { hasOpenModalSurface } from '../../app/ModalDialog';
import { resolveHistoryRowExportMessage } from '../../app/MessageExportMenu';
import { Button } from '@maka-agent/ui';
import {
  exportMessageFromBakaMessage,
  exportMessageFromRoomMessage,
  type ExportMessage,
} from '../../app/messageExport';
import {
  bakaSelectionId,
  countSelectedExportables,
  historySelectionId,
  isBakaMessageExportable,
  isHistoryRowExportable,
  isRoomMessageExportable,
  selectOrderedExportables,
} from '../../app/messageExportSelectionCore';
import { createMessageBatchExportController } from '../../app/MessageSelectionBar';
import type { UiService } from '../../../../../packages/plugin-sdk/src/index.js';
import type {
  QuickPanelInput,
  QuickToolHandle,
  QuickToolInput,
} from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import { openQuickToolPanel } from '../../app/quick-tool-host';
import { toast } from '../../app/toastStore';
import { activate as activateQuickQa } from '../../../../../plugins/application/quick-qa/ui/index';

const ASSISTANT_TEXT =
  'Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron';
const USER_TEXT = 'User first second third fourth';
const ROOM_PLAIN_TEXT =
  'Room one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty';
const ROOM_AGENT_TEXT =
  'Agent **bold** mercury venus earth mars jupiter saturn uranus neptune pluto ceres eris haumea makemake mercury venus earth mars jupiter saturn uranus neptune';
const BAKA_TEXT = 'Baka apple banana cherry date elderberry fig grape honeydew kiwi lemon mango';

mount(() => {
  installWorkbenchLocaleCatalog();
  toast.clear({ includePersistent: true });
  const exportState = signal('idle');
  const toastState = signal('none');
  const unsubToast = toast.subscribe(() => {
    const records = toast.snapshot();
    const latest = records[records.length - 1];
    toastState.set(latest ? `${latest.tone}:${latest.message}` : 'none');
  });
  cleanup(unsubToast);

  const waitTick = () => new Promise<void>((resolve) => setTimeout(resolve, 15));

  const sessionNames = ['Almost full', 'Implementation', 'Offline'];
  const host = {
    query: async (_endpoint: string, method: string, input: Record<string, unknown>) => {
      if (method === 'list') {
        return {
          revision: '1',
          after: null,
          sessions: sessionNames.map((id) => ({
            id,
            title: id,
            kind: 'agent',
            archived: false,
            workspace: { path: '/project/fixture' },
          })),
        };
      }
      if (method === 'source') {
        await waitTick();
        const source = input.source as {
          position?: { kind: 'live'; sequence: number; fact: string; itemIndex: number };
        };
        const isUser = source?.position?.sequence === 2;
        const text = isUser ? USER_TEXT : ASSISTANT_TEXT;
        return {
          kind: 'ready',
          through: input.through,
          source: {
            position: source.position,
            field: 'body',
            role: isUser ? 'user' : 'assistant',
            format: 'text',
            offset: 0,
            totalBytes: new TextEncoder().encode(text).byteLength,
            text,
          },
        };
      }
      return { text: ASSISTANT_TEXT };
    },
    command: async () => ({}),
    subscribe: () => () => {},
    exportMessageText: async (format: 'md' | 'txt', _title: string, content: string) => {
      await waitTick();
      const markers: [string, string][] = [
        ['Alpha beta gamma', 'assistant'],
        ['User first second', 'user'],
        ['Room one two three', 'room_human'],
        ['Agent', 'room_agent'],
        ['Baka apple banana', 'baka'],
      ];
      const ordered = markers
        .map(([needle, tag]) => ({ idx: content.indexOf(needle), tag }))
        .filter((entry) => entry.idx >= 0)
        .sort((a, b) => a.idx - b.idx)
        .map((entry) => entry.tag);
      if (format === 'txt' && ordered.length === 1 && ordered[0] === 'room_agent') {
        exportState.set('batch:cancelled');
        return { saved: false, mode: format };
      }
      if (ordered.length > 1) {
        exportState.set(`batch:${format}:${ordered.join(',')}`);
        return { saved: true, path: `/tmp/out.${format}`, mode: format };
      }
      const firstBodyLine = content.includes('Alpha beta gamma')
        ? 'assistant'
        : content.includes('Room one two three')
          ? 'room'
          : content.includes('Baka apple banana')
            ? 'baka'
            : 'other';
      exportState.set(`text:${format}:${firstBodyLine}`);
      return { saved: true, path: `/tmp/out.${format}`, mode: format };
    },
    exportMessageImage: async (mode: 'save' | 'copy', _title: string, html: string) => {
      await waitTick();
      const articleCount = (html.match(/<article class="msg /g) ?? []).length;
      if (articleCount > 1) {
        const markers: [string, string][] = [
          ['Alpha beta gamma', 'assistant'],
          ['User first second', 'user'],
          ['Room one two three', 'room_human'],
          ['mercury venus earth', 'room_agent'],
          ['Baka apple banana', 'baka'],
        ];
        const ordered = markers
          .map(([needle, tag]) => ({ idx: html.indexOf(needle), tag }))
          .filter((entry) => entry.idx >= 0)
          .sort((a, b) => a.idx - b.idx)
          .map((entry) => entry.tag);
        const truncated = html.includes('Baka apple banana');
        exportState.set(`batch:image:${mode}:${ordered.join(',')}:truncated=${truncated}`);
        return mode === 'copy'
          ? { copied: true, mode: 'png', truncated }
          : { saved: true, path: '/tmp/out.png', mode: 'png', truncated };
      }
      const target = html.includes('Alpha beta gamma')
        ? 'assistant'
        : html.includes('Room one two three')
          ? 'room'
          : html.includes('Baka apple banana')
            ? 'baka'
            : 'other';
      const truncated = target === 'baka';
      exportState.set(`image:${mode}:${target}:truncated=${truncated}`);
      return mode === 'copy'
        ? { copied: true, mode: 'png', truncated }
        : { saved: true, path: '/tmp/out.png', mode: 'png', truncated };
    },
  } as unknown as Host;

  const assistantRow = () => ({
    key: 'a1',
    messageId: 'a1',
    field: 'body' as const,
    role: 'assistant' as const,
    text: ASSISTANT_TEXT,
    totalBytes: ASSISTANT_TEXT.length,
    prefix: true,
    finalOutput: true,
    position: { kind: 'live' as const, sequence: 1, fact: 'f1', itemIndex: 0 },
    attachments: [],
  });

  const userRow = () => ({
    key: 'u1',
    messageId: 'u1',
    field: 'body' as const,
    role: 'user' as const,
    text: USER_TEXT,
    totalBytes: USER_TEXT.length,
    hasReferences: false,
    prefix: true,
    position: { kind: 'live' as const, sequence: 2, fact: 'f2', itemIndex: 0 },
    attachments: [],
  });

  const roomNow = Date.now();

  const roomHumanMsg = (): AgentRoomMessage => ({
    id: 'r1',
    sequence: 1,
    at: roomNow - 3000,
    author: { kind: 'human' },
    content: { text: ROOM_PLAIN_TEXT, attachments: [] },
    mentions: [],
    deliveries: [],
    reactions: [],
    pinned: false,
  });

  const roomAgentMsg = (): AgentRoomMessage => ({
    id: 'r2',
    sequence: 2,
    at: roomNow - 2000,
    author: {
      kind: 'session',
      execution: { sessionId: 'agent1', turnId: 't1', runId: 'run1' },
    },
    content: { text: ROOM_AGENT_TEXT, attachments: [] },
    mentions: [],
    deliveries: [],
    reactions: [],
    pinned: false,
  });

  const roomDeletedMsg = (): AgentRoomMessage => ({
    id: 'r3',
    sequence: 3,
    at: roomNow - 1000,
    deletedAt: roomNow - 900,
    author: { kind: 'human' },
    content: { text: 'Deleted room message', attachments: [] },
    mentions: [],
    deliveries: [],
    reactions: [],
    pinned: false,
  });

  const bakaMessages = [
    {
      sequence: 1,
      messageId: 'b1',
      index: 0,
      at: 1000,
      turnId: 't1',
      text: BAKA_TEXT,
    },
  ];

  const activeSession = signal('s1');
  const bakaShowSideNotes = signal(false);
  const bakaActiveTurn = signal(false);
  const assistantSideEnabled = signal(false);
  const rejectAssistantAsk = signal(false);
  const bakaScrollTick = signal(0);
  const bakaActionState = signal('idle');
  const bakaOpenedSide = signal('none');
  const bakaDraftQuotes = signal<QuoteRef[]>([]);
  const bakaSideQuestions = [
    {
      id: 'side-matched',
      title: 'Matched Baka side',
      activity: 'idle' as const,
      hasUnread: false,
    },
    {
      id: 'side-unmatched',
      title: 'Whole Baka side',
      activity: 'idle' as const,
      hasUnread: false,
    },
    {
      id: 'side-unread',
      title: 'Unread Baka side',
      activity: 'idle' as const,
      hasUnread: true,
    },
  ];
  const readingMode = signal<'chat' | 'trajectory'>('chat');
  const quickQaEnabled = signal(true);
  const rejectQuickQaOpen = signal(false);
  const slowNextSample = signal(false);
  const launcherOpened = signal(false);
  const launcherActiveEntry = signal<string | null>(null);
  const launcherCloseCount = signal(0);
  let nextQuickQaPanelId = 0;
  const quickQaPanel = signal<{ id: number; viewId: string; params?: unknown } | null>(null);
  const quickQaHandle = signal<QuickToolHandle | null>(null);
  const lastSamplePrompt = signal('none');
  const lastSampleSystemKind = signal('none');
  const lastSampleLang = signal('none');
  const staleCancelled = signal(false);
  const completedSamples = signal(0);
  const hotReloads = signal(0);
  let releaseSlowStream: (() => void) | null = null;

  const agentService: UiService = {
    query: async (method: string) => {
      if (method === 'list') return { sessions: [], revision: 1, after: null };
      throw new Error('unexpected agent query: ' + method);
    },
    mutation: async (method: string) => {
      if (method === 'openBaka') {
        return {
          reply: {
            receipt: {
              kind: 'recorded',
              outcome: {
                kind: 'returned',
                result: {
                  kind: 'success',
                  value: { kind: 'opened', sessionId: 'baka-session' },
                },
              },
            },
          },
        } as never;
      }
      throw new Error('unexpected agent mutation: ' + method);
    },
    beginMutation: async (method: string, input: unknown) => {
      if (method !== 'sample') throw new Error('unexpected beginMutation: ' + method);
      const payload = input as {
        system?: string;
        messages?: Array<{ role: string; content: string }>;
      };
      const last = payload.messages?.at(-1)?.content ?? '';
      lastSamplePrompt.set(last.replace(/\n/g, '|'));
      const system = payload.system ?? '';
      lastSampleSystemKind.set(
        system.includes('selected this text for a quick lookup')
          ? 'selection'
          : system.includes("Answer the user's question")
            ? 'default'
            : 'other',
      );
      lastSampleLang.set(
        system.includes('Respond in Simplified Chinese (zh-CN).')
          ? 'zh-CN'
          : system.includes('Respond in English')
            ? 'en'
            : 'default',
      );
      const isSlow = slowNextSample() || last.includes('Slow question');
      if (slowNextSample()) slowNextSample.set(false);
      let step = 0;
      return {
        cancel() {
          if (isSlow) staleCancelled.set(true);
        },
        async next() {
          await waitTick();
          if (isSlow) {
            if (step === 0) {
              step = 1;
              return { kind: 'progress', value: { text: 'Stale streaming partial…' } };
            }
            if (step === 1) {
              step = 2;
              await new Promise<void>((resolve) => {
                releaseSlowStream = resolve;
              });
              return { kind: 'progress', value: { text: ' STALE_RESURRECTED' } };
            }
            if (step === 2) {
              step = 3;
              return {
                kind: 'finished',
                reply: {
                  receipt: {
                    kind: 'returned',
                    result: {
                      kind: 'success',
                      value: {
                        modelId: 'test-model',
                        text: 'Stale streaming partial… STALE_RESURRECTED',
                        usage: { inputTokens: 10, outputTokens: 8 },
                        durationMs: 25,
                      },
                    },
                  },
                },
              };
            }
            return null;
          }
          if (step === 0) {
            step = 1;
            return { kind: 'progress', value: { text: 'Quick answer: **concise** explanation.' } };
          }
          if (step === 1) {
            step = 2;
            completedSamples.set(completedSamples() + 1);
            return {
              kind: 'finished',
              reply: {
                receipt: {
                  kind: 'returned',
                  result: {
                    kind: 'success',
                    value: {
                      modelId: 'test-model',
                      text: 'Quick answer: **concise** explanation.',
                      usage: { inputTokens: 10, outputTokens: 8 },
                      durationMs: 25,
                    },
                  },
                },
              },
            };
          }
          return null;
        },
      } as never;
    },
    subscribe: async () => {
      throw new Error('unexpected agent subscribe');
    },
  };

  const activateQuickQaExports = () => {
    const mod = activateQuickQa({
      services: { agent: [agentService] },
      application: {
        query: host.query,
        mutation: async () => ({ reply: {} }),
        beginMutation: async () => {
          throw new Error('unused');
        },
        subscribe: async () => {
          throw new Error('unused');
        },
      } as never,
    } as never);
    return {
      tool: mod.exports.tool as { render(props: { input: QuickToolInput }): JSX.Element },
      panel: mod.exports.question as { render(props: { input: QuickPanelInput }): JSX.Element },
    };
  };
  const initialExports = activateQuickQaExports();
  const quickQaToolExport = initialExports.tool;
  let quickQaPanelExport = initialExports.panel;
  const closeLauncher = () => {
    quickQaPanel.set(null);
    launcherOpened.set(false);
    launcherActiveEntry.set(null);
    launcherCloseCount.set(launcherCloseCount() + 1);
  };
  const quickQaToolInput: QuickToolInput = {
    startDictation: async () => {},
    open: () => launcherOpened.set(true),
    openSettings: () => {},
    openPanel: (viewId, options) =>
      openQuickToolPanel(
        'quick-qa',
        viewId,
        {
          enabled: quickQaEnabled,
          opened: launcherOpened,
          conversing: () => rejectQuickQaOpen(),
          close: async () => !rejectQuickQaOpen(),
          show: () => launcherOpened.set(true),
          clearSurface: () => quickQaPanel.set(null),
          canOpen: () => quickQaEnabled() && viewId === 'question',
          setPanel: (next) =>
            quickQaPanel.set({
              id: ++nextQuickQaPanelId,
              viewId: next.viewId,
              params: next.params,
            }),
        },
        options,
      ),
    openSession: async () => false,
    openStageUri: async () => false,
    currentSession: () => 's1',
    visible: launcherOpened,
    activeEntry: launcherActiveEntry,
    openSystemPermissions: () => {},
    enter: (id) => {
      quickQaPanel.set(null);
      launcherOpened.set(true);
      launcherActiveEntry.set(id);
    },
    close: closeLauncher,
    report: () => {},
    attach: (handle) => quickQaHandle.set(handle),
    query: () => '',
  };
  const historySummary = () => {
    const items = quickQaHandle()?.items() ?? [];
    const first = items[0];
    return first ? `${first.title}::${first.detail ?? ''}` : 'none';
  };
  const primaryFocused = signal(false);
  const siblingFocused = signal(false);
  const siblingEscapes = signal(0);
  const draft = signal('');
  let primaryInput: InputRef | null = null;
  let siblingButton: ViewRef | null = null;
  type FixtureEntry =
    | { kind: 'row'; id: string; row: ReturnType<typeof assistantRow> | ReturnType<typeof userRow> }
    | { kind: 'room'; id: string; message: AgentRoomMessage }
    | { kind: 'baka'; id: string; message: (typeof bakaMessages)[number] };
  const orderedEntries = (): FixtureEntry[] => [
    { kind: 'row', id: historySelectionId('a1'), row: assistantRow() },
    { kind: 'row', id: historySelectionId('u1'), row: userRow() },
    { kind: 'room', id: 'r1', message: roomHumanMsg() },
    { kind: 'room', id: 'r2', message: roomAgentMsg() },
    { kind: 'room', id: 'r3', message: roomDeletedMsg() },
    { kind: 'baka', id: bakaSelectionId(1), message: bakaMessages[0]! },
  ];
  const isEntryExportable = (entry: FixtureEntry) =>
    entry.kind === 'row'
      ? isHistoryRowExportable(entry.row, { allowAssistant: true })
      : entry.kind === 'room'
        ? isRoomMessageExportable(entry.message)
        : isBakaMessageExportable(entry.message);

  const roomCallbacks = {
    sessionId: 'room1',
    through: () => 10,
    isFirst: () => true,
    isContinuation: () => false,
    showDateDivider: () => false,
    dayLabel: () => ({ short: '10:32', long: 'Dec 9 Wednesday 10:32' }),
    isLive: () => false,
    isHighlighted: () => false,
    highlightTick: () => 0,
    isEditing: () => false,
    editDraft: () => '',
    setEditDraft: () => {},
    inspecting: () => null,
    repliedMessage: () => undefined,
    name: () => 'Agent',
    burstFor: () => 0,
    onReply: () => {},
    onJump: () => {},
    onReact: () => {},
    onTogglePin: () => {},
    onStartEdit: () => {},
    onSaveEdit: () => {},
    onCancelEdit: () => {},
    onDelete: () => {},
    onOpenAgent: () => {},
    onOpenLink: async () => {},
    onPreviewImage: () => {},
    onUserScroll: () => {},
  };

  function FixtureContent() {
    const pendingQuotes = signal<QuoteRef[]>([]);
    const destination = (name: string, existing: QuoteRef[]) => ({
      sessionId: name,
      async forwardDraftQuotes(incoming: QuoteRef): Promise<'saved' | 'full'> {
        const next = appendDistinctDraftQuotes(existing, [incoming], []);
        if (!next) return 'full';
        await waitTick();
        existing = next;
        pendingQuotes.set(next);
        const ids = existing.flatMap((q) =>
          q.transcript
            ? q.transcript.items.map(
                (m) => `${q.transcript!.source.sessionId}/${m.sourceMessageId}`,
              )
            : [q.text],
        );
        exportState.set(`${name}:${ids.join(',')}`);
        return 'saved';
      },
      focus: () => siblingButton?.focus(),
    });
    const destinations = [
      destination(
        'Almost full',
        Array.from({ length: 16 }, (_, n) => ({ text: String(n) })),
      ),
      destination('Implementation', [{ text: 'prior' }]),
      {
        ...destination('Offline', []),
        async forwardDraftQuotes(): Promise<never> {
          throw new UiError('Could not save the draft.');
        },
      },
    ];
    let createdCount = 0;
    let failNextSave = true;
    const createDestination = async () => {
      const id = `Created ${++createdCount}`;
      const draft = destination(id, []);
      destinations.push({
        ...draft,
        async forwardDraftQuotes(incoming: QuoteRef) {
          if (failNextSave) {
            failNextSave = false;
            throw new UiError('Could not save the draft.');
          }
          return draft.forwardDraftQuotes(incoming);
        },
      });
      return { id, kind: 'agent' as const, archived: false };
    };
    const batchExport = createMessageBatchExportController({
      focused: primaryFocused,
      canHandleEscape: () => !hasOpenModalSurface(),
      canSelect: () => readingMode() === 'chat',
      resetKey: activeSession,
      countSelected: (selectedIds) =>
        countSelectedExportables(
          orderedEntries(),
          selectedIds,
          (entry) => entry.id,
          isEntryExportable,
        ),
      resolveMessages: async (selectedIds, stillAlive) => {
        const chosen = selectOrderedExportables(
          orderedEntries(),
          selectedIds,
          (entry) => entry.id,
          isEntryExportable,
        );
        if (chosen.length === 0) return null;
        const resolved: ExportMessage[] = [];
        for (const entry of chosen) {
          if (!stillAlive()) return null;
          if (entry.kind === 'row') {
            const msg = await resolveHistoryRowExportMessage(host, entry.row, {
              sessionId: 's1',
              ownerKey: entry.row.key,
              through: 10,
              current: stillAlive,
            });
            if (!msg) return null;
            resolved.push(msg);
          } else if (entry.kind === 'room') {
            resolved.push(
              exportMessageFromRoomMessage(entry.message, {
                resolveSessionName: () => 'Agent',
                humanLabel: 'You',
              }),
            );
          } else {
            resolved.push(exportMessageFromBakaMessage(entry.message, { bakaLabel: 'Baka' }));
          }
        }
        return resolved;
      },
      conversationTitle: () => 'Fixture Thread',
    });

    effect(() => {
      if (siblingFocused()) {
        return keymap.bind('escape', () => siblingEscapes.set(siblingEscapes() + 1), {
          when: 'always',
        });
      }
    });

    return (
      <View style={{ padding: 16, gap: 16, width: 700 }}>
        <Text>{`baka-side:${bakaActionState()}|opened=${bakaOpenedSide()}|active=${bakaActiveTurn()}`}</Text>
        <View style={{ flexDirection: 'row', gap: 8, alignItems: 'center' }}>
          <Text>{`export-state:${exportState()}|toast:${toastState()}`}</Text>
          <Button
            accessibilityLabel="Toggle baka side notes"
            onPress={() => bakaShowSideNotes.set(!bakaShowSideNotes())}
          >
            <Text>Baka notes</Text>
          </Button>
          <Button
            accessibilityLabel="Toggle baka active turn"
            onPress={() => bakaActiveTurn.set(!bakaActiveTurn())}
          >
            <Text>Baka active</Text>
          </Button>
          <Button
            accessibilityLabel="Bump baka scroll tick"
            onPress={() => bakaScrollTick.set(bakaScrollTick() + 1)}
          >
            <Text>Baka scroll</Text>
          </Button>
          <Button
            accessibilityLabel="Toggle assistant side"
            onPress={() => assistantSideEnabled.set(!assistantSideEnabled())}
          >
            <Text>Row side</Text>
          </Button>
        </View>
        <View style={{ flexDirection: 'row', gap: 8 }}>
          <Text>{`sibling-escape:${siblingEscapes()}`}</Text>
          <Text>{`quick-qa:enabled=${quickQaEnabled()}|open=${quickQaPanel() !== null}|closes=${launcherCloseCount()}|staleCancelled=${staleCancelled()}|samples=${completedSamples()}|reloads=${hotReloads()}|system=${lastSampleSystemKind()}|lang=${lastSampleLang()}|history=${historySummary()}|prompt=${lastSamplePrompt()}`}</Text>
        </View>
        <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8 }}>
          <Button
            accessibilityLabel="Switch session"
            onPress={() => activeSession.set(activeSession() === 's1' ? 's2' : 's1')}
          >
            <Text>Switch session</Text>
          </Button>
          <Button
            accessibilityLabel="Switch view"
            onPress={() => readingMode.set(readingMode() === 'chat' ? 'trajectory' : 'chat')}
          >
            <Text>Switch view</Text>
          </Button>
          <Button
            accessibilityLabel="Toggle Quick Q&A"
            onPress={() => {
              const next = !quickQaEnabled();
              quickQaEnabled.set(next);
              if (!next) {
                quickQaPanel.set(null);
                launcherOpened.set(false);
              }
            }}
          >
            <Text>Toggle Quick Q&A</Text>
          </Button>
          <Button
            accessibilityLabel="Toggle reject open"
            onPress={() => rejectQuickQaOpen.set(!rejectQuickQaOpen())}
          >
            <Text>Toggle reject open</Text>
          </Button>
          <Button accessibilityLabel="Arm slow stream" onPress={() => slowNextSample.set(true)}>
            <Text>Arm slow stream</Text>
          </Button>
          <Button
            accessibilityLabel="Switch locale zh-CN"
            onPress={() => currentLocale.set('zh-CN')}
          >
            <Text>zh-CN</Text>
          </Button>
          <Button accessibilityLabel="Switch locale en" onPress={() => currentLocale.set('en')}>
            <Text>en</Text>
          </Button>
          <Button
            accessibilityLabel="Show QA history"
            onPress={() => {
              quickQaPanel.set(null);
              launcherOpened.set(true);
              launcherActiveEntry.set('history');
            }}
          >
            <Text>Show QA history</Text>
          </Button>
          <Button
            accessibilityLabel="Release stale stream"
            onPress={() => {
              const release = releaseSlowStream;
              releaseSlowStream = null;
              release?.();
            }}
          >
            <Text>Release stale stream</Text>
          </Button>
          <Button
            accessibilityLabel="Hot reload Quick Q&A"
            onPress={() => {
              const current = quickQaPanel();
              if (!current) return;
              quickQaPanelExport = activateQuickQaExports().panel;
              quickQaPanel.set({ ...current, id: ++nextQuickQaPanelId });
              hotReloads.set(hotReloads() + 1);
            }}
          >
            <Text>Hot reload</Text>
          </Button>
          <View
            onFocusIn={() => siblingFocused.set(true)}
            onFocusOut={() => siblingFocused.set(false)}
          >
            <Button
              ref={(node) => {
                siblingButton = node;
              }}
              accessibilityLabel="Focus sibling pane"
              onPress={() => siblingButton?.focus()}
            >
              <Text>Focus sibling pane</Text>
            </Button>
          </View>
        </View>
        <If when={quickQaEnabled()}>{quickQaToolExport.render({ input: quickQaToolInput })}</If>
        <Each of={quickQaPanel() ? [quickQaPanel()!] : []} key={(panel) => String(panel.id)}>
          {(panel) => (
            <View style={{ borderWidth: 1, borderRadius: 12 }}>
              {quickQaPanelExport.render({
                input: {
                  params: panel().params,
                  back: () => quickQaPanel.set(null),
                  close: closeLauncher,
                  enter: (id) => {
                    quickQaPanel.set(null);
                    launcherOpened.set(true);
                    launcherActiveEntry.set(id);
                  },
                  openSession: async () => false,
                },
              })}
            </View>
          )}
        </Each>
        <View
          onFocusIn={() => primaryFocused.set(true)}
          onFocusOut={() => primaryFocused.set(false)}
          style={{ gap: 16 }}
        >
          <MessageRow
            item={assistantRow}
            ownerKey={() => 'a1'}
            sessionId="s1"
            through={() => 10}
            previewImage={() => {}}
            openLink={async () => {}}
            userScroll={() => {}}
            toolMaxHeight={() => 400}
            quoteMessage={() => true}
            commentMessage={() => true}
            askSelection={(_row, passage) => {
              if (rejectAssistantAsk()) return false;
              bakaActionState.set(`assistant-ask:${passage.trim()}`);
              return true;
            }}
            canAskSelection={() =>
              assistantSideEnabled() &&
              !bakaDraftQuotes().some((q) =>
                isRunningQuote(q, 's1', [], bakaActiveTurn() ? 't1' : null),
              )
            }
            multiSelect={batchExport.selection}
            multiSelectId={() => historySelectionId('a1')}
            finalActions={(row, ownerKey, menu, selection, exporter, trailingIcons) => (
              <FinalActions
                row={row}
                ownerKey={ownerKey}
                sessionId="s1"
                through={() => 10}
                menu={menu}
                selection={selection}
                exporter={exporter}
                trailingIcons={trailingIcons}
                quote={() => true}
                comment={() => true}
                side={{
                  canAsk: () =>
                    assistantSideEnabled() &&
                    !bakaDraftQuotes().some((q) =>
                      isRunningQuote(q, 's1', [], bakaActiveTurn() ? 't1' : null),
                    ),
                  ask: (_row, passage) => {
                    if (rejectAssistantAsk()) return false;
                    bakaActionState.set(`assistant-ask:${passage?.trim() || 'whole'}`);
                    return true;
                  },
                }}
              />
            )}
          />
          <MessageRow
            item={userRow}
            ownerKey={() => 'u1'}
            sessionId="s1"
            through={() => 10}
            previewImage={() => {}}
            openLink={async () => {}}
            userScroll={() => {}}
            toolMaxHeight={() => 400}
            quoteMessage={() => true}
            commentMessage={() => true}
            multiSelect={batchExport.selection}
            multiSelectId={() => historySelectionId('u1')}
          />
          <RoomMessageRow
            {...roomCallbacks}
            message={roomHumanMsg}
            multiSelect={batchExport.selection}
          />
          <RoomMessageRow
            {...roomCallbacks}
            message={roomAgentMsg}
            multiSelect={batchExport.selection}
          />
          <RoomMessageRow
            {...roomCallbacks}
            message={roomDeletedMsg}
            multiSelect={batchExport.selection}
          />
          <BakaReply
            messages={() => bakaMessages}
            userScroll={() => {}}
            openLink={async () => {}}
            quote={(message, text) => {
              bakaActionState.set(`quote:${text.trim()}`);
              bakaDraftQuotes.set([
                {
                  text,
                  sourceMessageId: `baka/${message.sequence}`,
                  sourceTurnId: message.turnId,
                  source: {
                    sessionId: 's1',
                    sessionName: 'Baka',
                    capturedAt: 1000,
                    truncated: false,
                  },
                },
              ]);
              return true;
            }}
            comment={(_message, text) => {
              bakaActionState.set(`comment:${text.trim()}`);
              return true;
            }}
            askBeside={
              !bakaActiveTurn()
                ? (_message, text) => {
                    bakaActionState.set(`ask:${text?.trim() || 'whole'}`);
                    return true;
                  }
                : undefined
            }
            sideMarks={() => [
              {
                id: 'side-matched',
                title: 'Matched Baka side',
                quotes: ['elderberry'],
                open: bakaOpenedSide() === 'side-matched',
              },
              {
                id: 'side-unread',
                title: 'Unread Baka side',
                quotes: ['elderberry'],
                open: bakaOpenedSide() === 'side-unread',
              },
            ]}
            openSide={(id) => bakaOpenedSide.set(id)}
            replyNotes={(marked) => (
              <SideNotes
                questions={() =>
                  bakaShowSideNotes()
                    ? bakaSideQuestions.filter((item) => !marked().has(item.id) || item.hasUnread)
                    : []
                }
                shown={() => (bakaOpenedSide() === 'none' ? null : bakaOpenedSide())}
                open={(id) => bakaOpenedSide.set(id)}
              />
            )}
            scrollTick={bakaScrollTick}
            multiSelect={batchExport.selection}
          />
          <DraftQuotes
            owner={{
              quotes: bakaDraftQuotes,
              editable: () => true,
              removeQuote: (index) =>
                bakaDraftQuotes.set(bakaDraftQuotes().filter((_, i) => i !== index)),
              setQuoteNote: () => true,
            }}
            focusEditor={() => primaryInput?.focus()}
          />
          <ConversationSelectionBar
            controller={batchExport}
            enabled
            sessionId="s1"
            through={() => 10}
            title={() => 'Fixture Thread'}
            destinations={{
              projects: () => [],
              bakaSession: () => null,
              target: (id) => destinations.find((target) => target.sessionId === id) ?? null,
              create: createDestination,
              open: () => {
                throw new Error('Expected an open draft');
              },
            }}
            collect={(ids) =>
              orderedEntries().flatMap((entry) =>
                entry.kind === 'row' && ids.has(entry.id)
                  ? [{ kind: 'row' as const, rowId: entry.row.key, row: entry.row }]
                  : [],
              )
            }
          />
          <MessageQuotes quotes={pendingQuotes} />
          <View style={{ flexDirection: 'row', gap: 8, alignItems: 'center' }}>
            <Button accessibilityLabel="Focus primary draft" onPress={() => primaryInput?.focus()}>
              <Text>Focus primary draft</Text>
            </Button>
            <Button
              accessibilityLabel="Toggle reject assistant ask"
              onPress={() => rejectAssistantAsk.set(!rejectAssistantAsk())}
            >
              <Text>Reject ask</Text>
            </Button>
            <Input
              ref={(node) => {
                primaryInput = node;
              }}
              accessibilityLabel="Primary draft"
              value={draft()}
              onChange={({ value }) => draft.set(value)}
              style={{ flex: 1, minHeight: 28 }}
            />
          </View>
        </View>
      </View>
    );
  }

  return (
    <HostProvider value={host}>
      <FixtureContent />
    </HostProvider>
  );
});
