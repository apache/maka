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

import { host as shell, mount, signal, Storage, Text, View } from 'nsh';
import { Window } from 'nsh/desktop';
import type {
  AgentHistoryAttachment,
  AgentRoomHistoryPage,
  AgentRoomMessage,
  AgentSession,
  HistoryPosition,
} from '../../../../../packages/plugin-sdk/src/index.js';
import type { Host } from '../../app/host';
import { HostProvider } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { RoomReactionStrip } from '../../app/RoomReactions';
import { createRoomWorkspace } from '../../app/RoomWorkspace';
import { DEFAULT_SCROLL_POSITION_KEY_PREFIX } from '../../app/sessionScrollPositionCore';
import { useResolvedTheme } from '@maka-agent/ui';

const BASE_TIME = 1_760_000_000_000;
const WORKSPACE_PATH = '/work/maka';
const GUEST_ROOT_ID = 'a'.repeat(64);
const GUEST_SESSION_ID = `maka://root/${GUEST_ROOT_ID}/session/guest-room`;

function makeRoomSession(id: string, title: string): AgentSession {
  return {
    id,
    kind: 'room',
    revision: 1,
    title,
    labels: [],
    updatedAt: BASE_TIME,
    archived: false,
    pinned: false,
    parentSessionId: null,
    activity: 'idle',
    hasActiveChildren: false,
    hasUnread: false,
    tailMessageId: id + '-tail',
    branch: null,
    permissions: { access: 'workspace_write', requestPermissions: true },
    boundaryRevision: 1,
    binding: { id: '47a24946-26e1-4451-9584-19e5120dfab8', permissionEpoch: 1 },
    dataSource: {
      stateDomain: '0'.repeat(64),
      deployment: '47a24946-26e1-4451-9584-19e5120dfab8',
      namespace: [],
    },
    workspace: { projectId: 'project-1', path: WORKSPACE_PATH },
  };
}

function makeMessage(
  id: string,
  sequence: number,
  text: string,
  options?: { human?: boolean; replyTo?: string; attachments?: AgentHistoryAttachment[] },
): AgentRoomMessage {
  return {
    id,
    sequence,
    at: BASE_TIME + sequence * 60_000,
    author: options?.human
      ? { kind: 'human' }
      : {
          kind: 'session',
          execution: {
            sessionId: 'agent-1',
            turnId: 'turn-' + sequence,
            runId: 'run-' + sequence,
          },
        },
    content: { text, attachments: options?.attachments ?? [] },
    replyTo: options?.replyTo ?? null,
    mentions: [],
    deliveries: [],
  };
}

const EARLY_ATTACHMENT: AgentHistoryAttachment = {
  kind: 'pdf',
  name: 'early-spec.pdf',
  mimeType: 'application/pdf',
  bytes: 4096,
};

const TAIL_ATTACHMENT: AgentHistoryAttachment = {
  kind: 'pdf',
  name: 'tail-report.pdf',
  mimeType: 'application/pdf',
  bytes: 8192,
};

const ALPHA_EARLIER: AgentRoomMessage[] = Array.from({ length: 12 }, (_, i) => {
  const seq = i + 1;
  return makeMessage('m' + seq, seq, 'Alpha message ' + seq, { human: seq % 2 === 1 });
});

const ALPHA_TAIL: AgentRoomMessage[] = Array.from({ length: 48 }, (_, i) => {
  const seq = i + 13;
  if (seq === 14) {
    return makeMessage('m14', 14, 'Alpha attachment early 14', {
      human: false,
      attachments: [EARLY_ATTACHMENT],
    });
  }
  if (seq === 18) {
    return makeMessage('m18', 18, 'Alpha target message 18', { human: false });
  }
  if (seq === 58) {
    return makeMessage('m58', 58, 'Alpha attachment tail 58', {
      human: false,
      attachments: [TAIL_ATTACHMENT],
    });
  }
  if (seq === 60) {
    return makeMessage('m60', 60, 'Alpha message 60 replying to 18', {
      human: true,
      replyTo: 'm18',
    });
  }
  return makeMessage('m' + seq, seq, 'Alpha message ' + seq, { human: seq % 2 === 1 });
});

const ALPHA_HIDDEN_UPDATE: AgentRoomMessage = makeMessage(
  'm61',
  61,
  'Alpha message 61 arrived while hidden',
  { human: false },
);

const ALPHA_APPEND_PAGE1: AgentRoomMessage[] = Array.from({ length: 48 }, (_, i) => {
  const seq = i + 61;
  return makeMessage('m' + seq, seq, 'Alpha message ' + seq, { human: seq % 2 === 1 });
});

const ALPHA_APPEND_PAGE2: AgentRoomMessage[] = Array.from({ length: 52 }, (_, i) => {
  const seq = i + 109;
  return makeMessage('m' + seq, seq, 'Alpha message ' + seq, { human: seq % 2 === 1 });
});

const BETA_MESSAGES: AgentRoomMessage[] = [
  makeMessage('beta-1', 1, 'Beta welcome message', { human: false }),
  makeMessage('beta-2', 2, 'Beta latest update', { human: true }),
];

const GAMMA_MESSAGES: AgentRoomMessage[] = [
  makeMessage('gamma-1', 1, 'Gamma kickoff note', { human: false }),
  makeMessage('gamma-2', 2, 'Gamma prefetched tail', { human: true }),
];

const SAVED_MESSAGES: AgentRoomMessage[] = Array.from({ length: 48 }, (_, i) => {
  const seq = i + 1;
  return makeMessage('saved-' + seq, seq, 'Saved room message ' + seq, { human: seq % 2 === 1 });
});

const SWR_STALE_MESSAGES: AgentRoomMessage[] = [
  makeMessage('swr-1', 1, 'SWR cached message 1', { human: true }),
];

const SWR_FRESH_MESSAGES: AgentRoomMessage[] = [
  makeMessage('swr-1', 1, 'SWR cached message 1', { human: true }),
  makeMessage('swr-2', 2, 'SWR fresh unread message 2', { human: false }),
];

const GUEST_MESSAGES: AgentRoomMessage[] = [
  makeMessage('guest-1', 1, 'Guest room message 1', { human: false }),
];

const UNREAD_MESSAGES: AgentRoomMessage[] = Array.from({ length: 48 }, (_, i) => {
  const seq = i + 1;
  return makeMessage('u-' + seq, seq, 'Unread room message ' + seq, { human: seq <= 5 });
});

const STALE_STATE_MESSAGES: AgentRoomMessage[] = [
  makeMessage('stale-1', 1, 'Stale state room message 1', { human: false }),
];

const INFLIGHT_OLD_MESSAGES: AgentRoomMessage[] = Array.from({ length: 10 }, (_, i) => {
  const seq = i + 1;
  return makeMessage('inf-' + seq, seq, 'Inflight room message ' + seq, { human: seq <= 5 });
});

const INFLIGHT_NEW_MESSAGES: AgentRoomMessage[] = Array.from({ length: 38 }, (_, i) => {
  const seq = i + 11;
  return makeMessage('inf-' + seq, seq, 'Inflight room message ' + seq, { human: false });
});

const ROOM_SESSIONS: AgentSession[] = [
  makeRoomSession('room-alpha', 'Room Alpha'),
  makeRoomSession('room-beta', 'Room Beta'),
  makeRoomSession('room-gamma', 'Room Gamma'),
  makeRoomSession('room-slow', 'Room SlowWatch'),
  makeRoomSession('room-saved', 'Room Saved'),
  makeRoomSession('room-swr', 'Room SwrUnread'),
  makeRoomSession('room-unread', 'Room ColdUnread'),
  makeRoomSession('room-stale-state', 'Room StaleState'),
  { ...makeRoomSession('room-unseen', 'Room Unseen'), hasUnread: true },
  makeRoomSession('room-inflight', 'Room Inflight'),
];

const recorded = (value: unknown) => ({
  operationId: 'op_fixture',
  reply: {
    receipt: {
      kind: 'recorded',
      outcome: { kind: 'returned', result: { kind: 'success', value } },
    },
  },
});

function Fixture() {
  installWorkbenchLocaleCatalog();

  const selected = signal<string | null>('room-alpha');
  const splitRoomId = signal<string | null>(null);
  const roomsHeight = signal<number | undefined>(undefined);
  const metricsTick = signal(0);
  const bump = () => metricsTick.set(metricsTick() + 1);

  const watchOpens = new Map<string, number>();
  const watchCloses = new Map<string, number>();
  const historyReads = new Map<string, number>();
  const beforeReads = new Map<string, number>();
  const stateReads = new Map<string, number>();
  const observeReads = new Map<string, number>();
  const draftSaves = new Map<string, number>();
  const markReadCalls = new Map<string, number>();
  let lastOpenedAttachment = 'none';
  let lastDeliverResult = 'none';
  let savedStorageCheck = 'unchecked';

  let slowWatchReleased = false;
  let slowEdited = false;
  let slowHasNewMessage = false;
  let releaseSlowWatch: (() => void) | null = null;
  let slowFirstFrame: { through: number; revision: number } = { through: 2, revision: 2 };

  let swrHistoryHold = false;
  let swrFreshReady = false;
  let releaseSwrHistory: (() => void) | null = null;

  let alphaHasHiddenMessage = false;
  let alphaHiddenEditMode = false;
  let alphaSmallRevEdit = false;
  let alphaHoldMetaPage = false;
  let releaseAlphaMetaPage: (() => void) | null = null;
  let alphaMetaPages = 0;
  let alphaMultiPageMode = false;
  let alphaHoldAppendPage1 = false;
  let releaseAlphaAppendPage1: (() => void) | null = null;
  let alphaAppendPages = 0;
  const alphaWatchQueue: Array<{ kind: 'room'; through: number; revision: number }> = [];
  let alphaWatchWake: (() => void) | null = null;

  let staleStateCalls = 0;
  let inflightHoldPrefetch = false;
  let releaseInflightPrefetch: (() => void) | null = null;
  let inflightWatchReleased = false;
  let releaseInflightWatch: (() => void) | null = null;
  let inflightTailCalls = 0;

  const burstProbeMounted = signal(false);
  const burstProbeTick = signal(0);
  let burstClearCount = 0;

  let guestMembershipId = 'mem-1';
  let dropGuestWatch: (() => void) | null = null;

  const inc = (map: Map<string, number>, key: string) => {
    map.set(key, (map.get(key) ?? 0) + 1);
    bump();
  };

  shell.on('release-slow-watch', (mode: unknown) => {
    const kind = String(mode ?? 'new');
    if (kind === 'edit') {
      slowEdited = true;
      slowFirstFrame = { through: 1, revision: 2 };
    } else {
      slowHasNewMessage = true;
      slowFirstFrame = { through: 2, revision: 2 };
    }
    slowWatchReleased = true;
    const resolve = releaseSlowWatch;
    releaseSlowWatch = null;
    resolve?.();
  });

  shell.on('open-room', (value: unknown) => {
    const id = String(value);
    void rooms.open(id);
  });

  shell.on('limit-rooms-height', (value: unknown) => roomsHeight.set(Number(value)));

  shell.on('open-split', (value: unknown) => {
    const id = String(value);
    rooms.evictRoom(id);
    splitRoomId.set(id);
  });

  shell.on('seed-saved-position', () => {
    void Storage.setItem(
      DEFAULT_SCROLL_POSITION_KEY_PREFIX + 'room-saved',
      JSON.stringify({ kind: 'room', messageId: 'saved-10', offset: 12, nearTail: true }),
    ).then(() => {
      savedStorageCheck = 'seeded';
      bump();
    });
  });

  shell.on('check-saved-position', () => {
    void Storage.getItem(DEFAULT_SCROLL_POSITION_KEY_PREFIX + 'room-saved').then((raw) => {
      savedStorageCheck = raw ? 'present' : 'cleared';
      bump();
    });
  });

  shell.on('arm-swr-unread', () => {
    swrHistoryHold = true;
    swrFreshReady = true;
    bump();
  });

  shell.on('release-swr-history', () => {
    swrHistoryHold = false;
    const resolve = releaseSwrHistory;
    releaseSwrHistory = null;
    resolve?.();
  });

  shell.on('push-alpha-hidden-updates', () => {
    alphaHasHiddenMessage = true;
    alphaWatchQueue.push(
      { kind: 'room', through: 60, revision: 2 },
      { kind: 'room', through: 60, revision: 3 },
      { kind: 'room', through: 61, revision: 4 },
    );
    const wake = alphaWatchWake;
    alphaWatchWake = null;
    wake?.();
  });

  shell.on('push-alpha-hidden-edit-held', () => {
    alphaHiddenEditMode = true;
    alphaHoldMetaPage = true;
    alphaWatchQueue.push({ kind: 'room', through: 60, revision: 2 });
    const wake = alphaWatchWake;
    alphaWatchWake = null;
    wake?.();
  });

  shell.on('release-alpha-meta-page', () => {
    alphaHoldMetaPage = false;
    const resolve = releaseAlphaMetaPage;
    releaseAlphaMetaPage = null;
    resolve?.();
  });

  shell.on('push-alpha-high-rev', () => {
    alphaWatchQueue.push({ kind: 'room', through: 60, revision: 8_310_401_980_222_983 });
    const wake = alphaWatchWake;
    alphaWatchWake = null;
    wake?.();
  });

  shell.on('push-alpha-smaller-rev-edit', () => {
    alphaHasHiddenMessage = true;
    alphaSmallRevEdit = true;
    alphaWatchQueue.push(
      { kind: 'room', through: 61, revision: 8_310_401_980_222_983 },
      { kind: 'room', through: 61, revision: 773_210_933_658_598 },
    );
    const wake = alphaWatchWake;
    alphaWatchWake = null;
    wake?.();
  });

  shell.on('push-alpha-multipage-append', () => {
    alphaMultiPageMode = true;
    alphaHoldAppendPage1 = true;
    alphaWatchQueue.push({ kind: 'room', through: 160, revision: 2 });
    const wake = alphaWatchWake;
    alphaWatchWake = null;
    wake?.();
  });

  shell.on('release-alpha-append-page1', () => {
    alphaHoldAppendPage1 = false;
    const resolve = releaseAlphaAppendPage1;
    releaseAlphaAppendPage1 = null;
    resolve?.();
  });

  shell.on('arm-inflight-prefetch', () => {
    inflightHoldPrefetch = true;
    bump();
  });

  shell.on('release-inflight-prefetch', () => {
    inflightHoldPrefetch = false;
    const resolve = releaseInflightPrefetch;
    releaseInflightPrefetch = null;
    resolve?.();
  });

  shell.on('release-inflight-watch', () => {
    inflightWatchReleased = true;
    const resolve = releaseInflightWatch;
    releaseInflightWatch = null;
    resolve?.();
  });

  shell.on('burst-probe', (action: unknown) => {
    const cmd = String(action);
    if (cmd === 'trigger') {
      burstProbeTick.set(1);
      burstProbeMounted.set(true);
    } else if (cmd === 'unmount') {
      burstProbeMounted.set(false);
    } else if (cmd === 'remount') {
      burstProbeMounted.set(true);
    }
    bump();
  });

  shell.on('rejoin-guest', () => {
    guestMembershipId = 'mem-2';
    const drop = dropGuestWatch;
    dropGuestWatch = null;
    drop?.();
  });

  shell.on('probe-guest-flush', () => {
    void rooms.flush().then(async () => {
      const mem2 = await Storage.getItem('maka.room.draft.mem-2');
      lastDeliverResult = mem2 && mem2.includes('guest draft mem2') ? 'ok' : 'fail';
      bump();
    });
  });

  const slowMessages = (): AgentRoomMessage[] => {
    const first = makeMessage(
      'slow-1',
      1,
      slowEdited ? 'Slow room edited message' : 'Slow room initial message',
      { human: false },
    );
    if (!slowHasNewMessage) return [first];
    return [first, makeMessage('slow-2', 2, 'Slow room catchup message', { human: false })];
  };

  const historyFor = (sessionId: string, position: HistoryPosition): AgentRoomHistoryPage => {
    if (sessionId === 'room-alpha') {
      if (position.kind === 'before_message') {
        inc(beforeReads, sessionId);
        return {
          items: ALPHA_EARLIER,
          through: alphaHasHiddenMessage ? 61 : 60,
          before: null,
          after: 'm13',
        };
      }
      if (position.kind === 'after_message' && alphaMultiPageMode) {
        if (position.messageId === 'm60') {
          return {
            items: ALPHA_APPEND_PAGE1,
            through: 160,
            before: 'm60',
            after: 'm108',
          };
        }
        if (position.messageId === 'm108') {
          return {
            items: ALPHA_APPEND_PAGE2,
            through: 160,
            before: 'm108',
            after: null,
          };
        }
      }
      if (position.kind === 'after_message' && alphaHasHiddenMessage) {
        return {
          items: [ALPHA_HIDDEN_UPDATE],
          through: 61,
          before: 'm60',
          after: null,
        };
      }
      if (position.kind === 'message') {
        if (alphaHiddenEditMode && position.messageId === 'm1') {
          const editedEarlier = ALPHA_EARLIER.map((item) =>
            item.id === 'm1'
              ? { ...item, content: { ...item.content, text: 'Alpha edited after hidden' } }
              : item,
          );
          return {
            items: editedEarlier,
            through: 60,
            before: null,
            after: 'm13',
          };
        }
        const tailItems = alphaSmallRevEdit
          ? ALPHA_TAIL.map((item) =>
              item.id === 'm60'
                ? {
                    ...item,
                    content: {
                      ...item.content,
                      text: 'Alpha m60 edited at smaller fingerprint',
                    },
                  }
                : item,
            )
          : ALPHA_TAIL;
        const items = alphaHasHiddenMessage ? [...tailItems, ALPHA_HIDDEN_UPDATE] : tailItems;
        return {
          items,
          through: alphaHasHiddenMessage ? 61 : 60,
          before: 'm13',
          after: null,
        };
      }
      if (
        position.kind === 'after_message' &&
        alphaHiddenEditMode &&
        position.messageId === 'm12'
      ) {
        return {
          items: ALPHA_TAIL,
          through: 60,
          before: 'm13',
          after: null,
        };
      }
      const items = alphaHasHiddenMessage ? [...ALPHA_TAIL, ALPHA_HIDDEN_UPDATE] : ALPHA_TAIL;
      return {
        items,
        through: alphaHasHiddenMessage ? 61 : 60,
        before: 'm13',
        after: null,
      };
    }
    if (sessionId === 'room-beta') {
      return { items: BETA_MESSAGES, through: 2, before: null, after: null };
    }
    if (sessionId === 'room-gamma') {
      return { items: GAMMA_MESSAGES, through: 2, before: null, after: null };
    }
    if (sessionId === 'room-saved') {
      return { items: SAVED_MESSAGES, through: 48, before: null, after: null };
    }
    if (sessionId === 'room-swr') {
      const items = swrFreshReady ? SWR_FRESH_MESSAGES : SWR_STALE_MESSAGES;
      return { items, through: items.length, before: null, after: null };
    }
    if (sessionId === GUEST_SESSION_ID) {
      return { items: GUEST_MESSAGES, through: 1, before: null, after: null };
    }
    if (sessionId === 'room-unread') {
      return { items: UNREAD_MESSAGES, through: 48, before: null, after: null };
    }
    if (sessionId === 'room-stale-state') {
      return { items: STALE_STATE_MESSAGES, through: 1, before: null, after: null };
    }
    if (sessionId === 'room-inflight') {
      if (position.kind === 'after_message') {
        return { items: INFLIGHT_NEW_MESSAGES, through: 48, before: 'inf-10', after: null };
      }
      if (position.kind === 'message') {
        return { items: INFLIGHT_OLD_MESSAGES, through: 48, before: null, after: 'inf-11' };
      }
      if (inflightTailCalls <= 1) {
        return { items: INFLIGHT_OLD_MESSAGES, through: 10, before: null, after: null };
      }
      return {
        items: [...INFLIGHT_OLD_MESSAGES, ...INFLIGHT_NEW_MESSAGES],
        through: 48,
        before: null,
        after: null,
      };
    }
    if (sessionId === 'room-slow') {
      const list = slowMessages();
      if (position.kind === 'after_message' && slowHasNewMessage) {
        return { items: [list[1]!], through: 2, before: 'slow-1', after: null };
      }
      return {
        items: list,
        through: list.length,
        before: null,
        after: null,
      };
    }
    return { items: [], through: 0, before: null, after: null };
  };

  const stubHost = {
    rootId: 'local',
    session(sessionId: string) {
      return {
        loadDraft: async () => ({
          revision: 0,
          text: '',
          attachments: [],
          mentions: [],
          replyTo: null,
        }),
        saveDraft: async (revision: number, edit: Record<string, unknown>) => {
          inc(draftSaves, sessionId);
          return { revision: revision + 1, ...edit };
        },
        pending: async () => [],
        watchUploads: () => ({
          next: () => new Promise<never>(() => {}),
          close: async () => {},
        }),
      };
    },
    async query(endpoint: string, method: string, input: Record<string, unknown> = {}) {
      if (endpoint === 'agent' && method === 'joinedRooms') {
        return {
          rooms: [
            {
              sessionId: GUEST_SESSION_ID,
              membershipId: guestMembershipId,
              title: 'Guest Room',
              hostName: 'Remote Mac',
              homeRootId: GUEST_ROOT_ID,
              roomId: 'guest-room',
              mode: 'interactive',
              name: 'Guest',
              localSessionId: null,
            },
          ],
        };
      }
      if (endpoint === 'agent' && method === 'roomState') {
        const sessionId = String(input.sessionId ?? '');
        inc(stateReads, sessionId);
        if (sessionId === 'room-stale-state') {
          staleStateCalls += 1;
          const fresh = staleStateCalls >= 2;
          return {
            topic: fresh ? 'Fresh calibrated topic' : 'Stale initial topic',
            members: [
              {
                sessionId: 'agent-1',
                title: 'Builder Agent',
                activity: 'idle',
                pendingInteractions: 0,
                archived: false,
                unavailable: false,
              },
            ],
            pinned: fresh ? STALE_STATE_MESSAGES : [],
            ownerDisplayName: 'M4n5ter',
          };
        }
        return {
          topic: 'Topic for ' + sessionId,
          members: [
            {
              sessionId: 'agent-1',
              title: 'Builder Agent',
              activity: 'idle',
              pendingInteractions: 0,
              archived: false,
              unavailable: false,
            },
          ],
          pinned: [],
          ownerDisplayName: 'M4n5ter',
        };
      }
      if (endpoint === 'agent' && method === 'history') {
        const sessionId = String(input.sessionId ?? '');
        const position = (input.position ?? { kind: 'tail' }) as HistoryPosition;
        if (sessionId === 'room-swr' && swrHistoryHold) {
          await new Promise<void>((resolve) => {
            releaseSwrHistory = resolve;
          });
        }
        if (sessionId === 'room-inflight' && position.kind === 'tail') {
          inflightTailCalls += 1;
          if (inflightHoldPrefetch) {
            await new Promise<void>((resolve) => {
              releaseInflightPrefetch = resolve;
            });
          }
        }
        if (
          sessionId === 'room-alpha' &&
          alphaHiddenEditMode &&
          (position.kind === 'message' || position.kind === 'after_message')
        ) {
          alphaMetaPages += 1;
          bump();
          if (alphaHoldMetaPage) {
            await new Promise<void>((resolve) => {
              releaseAlphaMetaPage = resolve;
            });
          }
        }
        if (sessionId === 'room-alpha' && alphaMultiPageMode && position.kind === 'after_message') {
          alphaAppendPages += 1;
          bump();
          if (position.messageId === 'm60' && alphaHoldAppendPage1) {
            await new Promise<void>((resolve) => {
              releaseAlphaAppendPage1 = resolve;
            });
          }
        }
        inc(historyReads, sessionId);
        return { kind: 'room', page: historyFor(sessionId, position) };
      }
      if (endpoint === 'agent' && method === 'observe') {
        const sessionId = String(input.sessionId ?? '');
        inc(observeReads, sessionId);
        if (sessionId === 'room-swr' && swrFreshReady) {
          return {
            session: {
              ...makeRoomSession('room-swr', 'Room SwrUnread'),
              hasUnread: true,
              lastReadMessageId: 'swr-1',
            },
          };
        }
        if (sessionId === 'room-unread') {
          return {
            session: {
              ...makeRoomSession('room-unread', 'Room ColdUnread'),
              hasUnread: true,
              lastReadMessageId: 'u-5',
            },
          };
        }
        if (sessionId === 'room-inflight') {
          return {
            session: {
              ...makeRoomSession('room-inflight', 'Room Inflight'),
              hasUnread: true,
              lastReadMessageId: 'inf-5',
            },
          };
        }
        return {
          session:
            ROOM_SESSIONS.find((s) => s.id === sessionId) ?? makeRoomSession(sessionId, sessionId),
        };
      }
      if (endpoint === 'agent' && method === 'roles') {
        return { revision: 0, roles: [], writableLocations: [] };
      }
      if (endpoint === 'agent' && method === 'list') {
        return { sessions: ROOM_SESSIONS, next: null };
      }
      if (endpoint === 'agent' && method === 'search') {
        return { sessions: ROOM_SESSIONS };
      }
      if (endpoint === 'agent' && method === 'roomSpace') {
        return { kind: 'layout', layout: null };
      }
      return {};
    },
    async subscribe(endpoint: string, method: string, input: Record<string, unknown> = {}) {
      if (endpoint === 'agent' && method === 'catalog') {
        let first = true;
        return {
          async next() {
            if (first) {
              first = false;
              return { sessions: ROOM_SESSIONS, after: null, revision: '1', needsYouCount: 0 };
            }
            return new Promise<never>(() => {});
          },
          async close() {},
        };
      }
      if (endpoint === 'agent' && (method === 'watch' || method === 'watchRoom')) {
        const sessionId = String(input.sessionId ?? '');
        inc(watchOpens, sessionId);
        let firstSent = false;
        let closed = false;
        return {
          async next() {
            if (closed) return null;
            if (!firstSent) {
              firstSent = true;
              if (sessionId === 'room-slow' && !slowWatchReleased) {
                await new Promise<void>((resolve) => {
                  releaseSlowWatch = resolve;
                });
                if (closed) return null;
                return { kind: 'room', ...slowFirstFrame };
              }
              if (sessionId === 'room-inflight' && !inflightWatchReleased) {
                await new Promise<void>((resolve) => {
                  releaseInflightWatch = resolve;
                });
                if (closed) return null;
                return { kind: 'room', through: 48, revision: 2 };
              }
              const through =
                sessionId === 'room-alpha'
                  ? 60
                  : sessionId === 'room-saved' ||
                      sessionId === 'room-unread' ||
                      sessionId === 'room-inflight'
                    ? 48
                    : sessionId === GUEST_SESSION_ID || sessionId === 'room-stale-state'
                      ? 1
                      : 2;
              return { kind: 'room', through, revision: 1 };
            }
            if (sessionId === 'room-alpha') {
              while (!closed) {
                const queued = alphaWatchQueue.shift();
                if (queued) return queued;
                await new Promise<void>((resolve) => {
                  alphaWatchWake = resolve;
                });
              }
              return null;
            }
            if (sessionId === GUEST_SESSION_ID && guestMembershipId === 'mem-1') {
              await new Promise<void>((resolve) => {
                dropGuestWatch = resolve;
              });
              throw new Error('guest membership replaced');
            }
            return new Promise<never>(() => {});
          },
          async close() {
            if (!closed) {
              closed = true;
              inc(watchCloses, sessionId);
              const wake = alphaWatchWake;
              alphaWatchWake = null;
              wake?.();
            }
          },
        };
      }
      return {
        next: () => new Promise<never>(() => {}),
        close: async () => {},
      };
    },
    async control(method: string, input: Record<string, unknown> = {}) {
      if (method === 'markRead') {
        inc(markReadCalls, String(input.sessionId ?? ''));
      }
      return recorded({});
    },
    async mutation() {
      return recorded({});
    },
  } as unknown as Host;

  const rooms = createRoomWorkspace({
    host: stubHost,
    selected,
    selectRoom: (id) => {
      selected.set(id);
      return true;
    },
    agentSession: () => null,
    active: () => true,
    visible: () => true,
    foreground: () => true,
    browser: () => ({
      open: () => {},
      toggle: () => {},
      navigationDocked: true,
      previewDocked: false,
      expanded: false,
      hidden: false,
    }),
    excludedRoomIds: () => (splitRoomId() ? [splitRoomId()!] : []),
    closeNavigation: () => {},
    openAgent: () => {},
    openRoom: (id) => {
      void rooms.open(id);
    },
    openLink: async () => {},
    openAttachment: (att) => {
      const msgId = att.source.kind === 'room' ? att.source.messageId : 'other';
      lastOpenedAttachment = msgId + ':' + att.name;
      bump();
    },
  });

  const metricSummary = () => {
    metricsTick();
    return [
      'sel=' + (selected() ?? 'none'),
      'alpha:w=' + (watchOpens.get('room-alpha') ?? 0) + '/' + (watchCloses.get('room-alpha') ?? 0),
      'alpha:h=' + (historyReads.get('room-alpha') ?? 0),
      'alpha:s=' + (stateReads.get('room-alpha') ?? 0),
      'alpha:b=' + (beforeReads.get('room-alpha') ?? 0),
      'gamma:h=' + (historyReads.get('room-gamma') ?? 0),
      'slow:h=' + (historyReads.get('room-slow') ?? 0),
      'slow:s=' + (stateReads.get('room-slow') ?? 0),
      'slow:o=' + (observeReads.get('room-slow') ?? 0),
      'swr:h=' + (historyReads.get('room-swr') ?? 0),
      'swr:mr=' + (markReadCalls.get('room-swr') ?? 0),
      'unread:mr=' + (markReadCalls.get('room-unread') ?? 0),
      'inf:mr=' + (markReadCalls.get('room-inflight') ?? 0),
      'inf:h=' + (historyReads.get('room-inflight') ?? 0),
      'ameta=' + alphaMetaPages,
      'aapp=' + alphaAppendPages,
      'bclear=' + burstClearCount,
      'guest:w=' +
        (watchOpens.get(GUEST_SESSION_ID) ?? 0) +
        '/' +
        (watchCloses.get(GUEST_SESSION_ID) ?? 0),
      'att=' + lastOpenedAttachment,
      'deliv=' + lastDeliverResult,
      'saved=' + savedStorageCheck,
      'saves=' + (draftSaves.get('room-alpha') ?? 0),
    ].join(' ');
  };

  return (
    <HostProvider value={stubHost}>
      <View
        style={{
          flex: 1,
          backgroundColor: useResolvedTheme().colors.surface,
          flexDirection: 'column',
        }}
      >
        <View
          style={{
            paddingHorizontal: 12,
            paddingVertical: 4,
            backgroundColor: useResolvedTheme().colors.surface,
          }}
        >
          <Text
            testID="room-metrics"
            style={{ fontSize: 11, color: useResolvedTheme().colors.muted }}
          >
            {metricSummary()}
          </Text>
        </View>
        <View style={{ flex: 1, minHeight: 0, flexDirection: 'row' }}>
          <View
            style={{
              width: 240,
              borderRightWidth: 1,
              borderRightColor: useResolvedTheme().colors.lineSoft,
              padding: 8,
            }}
          >
            {rooms.navigation({ contentHeight: () => roomsHeight() })}
          </View>
          <View style={{ flex: 1, minHeight: 0 }}>
            {rooms.content()}
            <If when={burstProbeMounted()}>
              <RoomReactionStrip
                sessionId="room-alpha"
                messageId={() => 'burst-probe-msg'}
                reactions={() => [{ emoji: '👍', actors: [{ kind: 'human' }] }]}
                burstFor={() => burstProbeTick()}
                onBurstDone={() => {
                  burstClearCount += 1;
                  burstProbeTick.set(0);
                  bump();
                }}
                name={(id) => id}
                onToggle={() => {}}
                onOpenAgent={() => {}}
              />
            </If>
          </View>
        </View>
      </View>
    </HostProvider>
  );
}

mount(() => (
  <Window id="main" title="Room Switch Perf Fixture">
    <Fixture />
  </Window>
));
