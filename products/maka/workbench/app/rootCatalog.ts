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

import { cleanup, computed, effect, signal, untracked } from 'nsh';
import type {
  AgentProjectCursor,
  AgentProjectsPage,
  AgentSession,
  AgentSessionFilter,
  AgentSessionPage,
  AgentSessionPosition,
} from '../../../../packages/plugin-sdk/src/index.js';
import { assembleChildren, type ObservedState } from './bakaTranscriptCore';
import { trackWorkerProgress } from './workerProgress';
import {
  mirrorPage,
  type MirrorProjects,
  type MirrorReply,
  type MirrorSessions,
} from '../../../../plugins/shared/makaServer';
import {
  mergeMountedCatalogHead,
  rejectsExcludeScheduled,
  updateMountedCatalogStatus,
} from './catalogStatus';
import type { SessionGroup, SessionGroupsView } from './sessionGroups';
import type { Output } from './host';
import { readMirror, rootClient, type RootSubscription } from './rootClient';
import {
  checkoutKey,
  checkoutPath,
  groupLogicalProjects,
  mergeCatalogHeads,
  normalizeRepositoryIdentity,
  type CatalogProject,
  type CatalogSession,
  type RootInfo,
  type ScopedCatalogRow,
} from './scopedRoots';
import { isObservationCancelled, UiError } from './text';
import { collectUnread } from './unread';
import { hiddenInConversations } from './sessionNesting';
import { workForRoot } from './bakaWorkbench';
import { mergeBakaChildren } from './conversationGroups';

const PAGE_SIZE = 32;

type RootBakaOpenChoice = NonNullable<Output<'agent', 'watchBakaOutbox'>['openChoices']>[number];

export type RootSessionGroupsState = {
  readonly groups: readonly SessionGroup[];
  readonly loaded: boolean;
  readonly error?: unknown;
};

export type RootBakaState = {
  readonly ready: boolean;
  readonly sessionId: string | null;
  readonly activeSessionId: string | null;
  readonly unread: boolean;
  readonly unreadThrough: number | null;
  readonly hasUnreadSessionRow: boolean;
  readonly openChoiceCount: number;
  readonly openChoices: readonly RootBakaOpenChoice[];
  readonly session?: CatalogSession | null;
  readonly activeWorkers?: readonly CatalogSession[];
  readonly workers: readonly CatalogSession[];
  readonly workerReceipts?: ReadonlyMap<string, ObservedState>;
};

type Window = {
  page: { after: string | null };
  headCount: number;
} & (
  | { headRevision: string; sessions: Map<string, AgentSession> }
  | { headRevision: null; sessions: Map<string, CatalogSession> }
);
type RootRead = {
  root: RootInfo;
  filter: AgentSessionFilter;
  mirrored: boolean;
  topologyKey: string;
  stream?: RootSubscription<AgentSessionPage>;
  bakaStream?: RootSubscription<Output<'agent', 'watchBakaOutbox'>>;
  bakaTimer?: ReturnType<typeof setTimeout>;
  bakaReady?: boolean;
  bakaError?: boolean;
  bakaSessionId?: string | null;
  activeBakaSessionId?: string | null;
  bakaUnread?: boolean;
  bakaUnreadThrough?: number | null;
  bakaOpenChoices?: readonly RootBakaOpenChoice[];
  bakaSelfStream?: RootSubscription<AgentSessionPage>;
  bakaSelfTimer?: ReturnType<typeof setTimeout>;
  bakaSelfSessionId?: string | null;
  bakaSelfRow?: CatalogSession | null;
  bakaWorkerStream?: RootSubscription<AgentSessionPage>;
  bakaWorkerTimer?: ReturnType<typeof setTimeout>;
  bakaWorkerSessionId?: string | null;
  bakaWorkers?: CatalogSession[];
  bakaReceiptStream?: RootSubscription<Output<'agent', 'watchWorkerProgress'>>;
  bakaReceiptTimer?: ReturnType<typeof setTimeout>;
  bakaReceiptSessionId?: string | null;
  bakaReceiptReset?: () => void;
  bakaWorkerReceipts?: ReadonlyMap<string, ObservedState>;
  window?: Window;
  recentMentions?: Promise<{ sessions: AgentSession[]; complete: boolean }>;
  mirrorCursor?: unknown | null;
  mirrorSyncedAt?: number;
  mirrorProjectNames?: Map<string, string>;
  cursors: Set<string>;
  extending?: Window;
  catalogError?: unknown;
  projectError?: unknown;
  projects?: CatalogProject[];
  sessionGroupsToken?: object;
  sessionGroupsStream?: RootSubscription<SessionGroupsView>;
  sessionGroupsTimer?: ReturnType<typeof setTimeout>;
  sessionGroups?: readonly SessionGroup[];
  sessionGroupsLoaded?: boolean;
  sessionGroupsError?: unknown;
  groupedToken?: object;
  groupedStream?: RootSubscription<AgentSessionPage>;
  groupedTimer?: ReturnType<typeof setTimeout>;
  groupedSessions?: Map<string, AgentSession>;
  groupedError?: unknown;
};

const listInput = (
  filter: AgentSessionFilter,
  position: AgentSessionPosition = { kind: 'start' },
) => ({
  kind: 'agent' as const,
  filter,
  rootsOnly: filter === 'all',
  scope: { kind: 'all' as const },
  position,
});

function* mountedMentions(ordinary: Iterable<AgentSession>, grouped: Iterable<AgentSession>) {
  yield* ordinary;
  yield* grouped;
}

export function createRootCatalog(
  active: () => boolean,
  roots: () => readonly RootInfo[],
  checkConnections: () => void,
  options?: {
    excludeCatalogRootId?: () => string | null;
    desktopWorkbench?: boolean;
  },
) {
  const excludedCatalogRootId = () => options?.excludeCatalogRootId?.() ?? null;
  const localSessions = signal<readonly AgentSession[]>([]);
  let localGroupedSessions: readonly AgentSession[] = [];
  const filter = signal<AgentSessionFilter>('all');
  const groupedConsumers = new Set<symbol>();
  const groupedSessionsActive = signal(false);
  const computerFilter = signal<string | null>(null);
  const extent = signal(PAGE_SIZE);
  const change = signal(0);
  const restart = signal(0);
  const sources = new Map<string, RootRead>();
  const identities = new Map<string, string | null>();
  const inFlight = new Set<string>();
  let alive = true;
  const publish = () => change.set(change() + 1);
  const owns = (read: RootRead) => alive && sources.get(read.root.rootId) === read;
  const close = (stream?: { close(): Promise<void> }) =>
    stream?.close().catch((reason) => console.warn('Could not close Root catalog:', reason));
  const stopBakaWorkers = (read: RootRead) => {
    clearTimeout(read.bakaWorkerTimer);
    read.bakaWorkerTimer = undefined;
    read.bakaWorkerSessionId = null;
    const workerStream = read.bakaWorkerStream;
    read.bakaWorkerStream = undefined;
    void close(workerStream);
  };
  const stopBakaSelf = (read: RootRead) => {
    clearTimeout(read.bakaSelfTimer);
    read.bakaSelfTimer = undefined;
    read.bakaSelfSessionId = null;
    read.bakaSelfRow = null;
    const selfStream = read.bakaSelfStream;
    read.bakaSelfStream = undefined;
    void close(selfStream);
  };
  const stopBakaReceipts = (read: RootRead) => {
    clearTimeout(read.bakaReceiptTimer);
    read.bakaReceiptTimer = undefined;
    read.bakaReceiptSessionId = null;
    read.bakaReceiptReset?.();
    read.bakaReceiptReset = undefined;
    read.bakaWorkerReceipts = undefined;
    const receiptStream = read.bakaReceiptStream;
    read.bakaReceiptStream = undefined;
    void close(receiptStream);
  };
  const stopBaka = (read: RootRead) => {
    clearTimeout(read.bakaTimer);
    read.bakaTimer = undefined;
    const bakaStream = read.bakaStream;
    read.bakaStream = undefined;
    void close(bakaStream);
    stopBakaSelf(read);
    stopBakaWorkers(read);
    stopBakaReceipts(read);
  };
  const stopGroupedSessions = (read: RootRead) => {
    read.groupedToken = undefined;
    clearTimeout(read.groupedTimer);
    read.groupedTimer = undefined;
    const groupedStream = read.groupedStream;
    read.groupedStream = undefined;
    void close(groupedStream);
  };
  const stopSessionGroups = (read: RootRead) => {
    read.sessionGroupsToken = undefined;
    clearTimeout(read.sessionGroupsTimer);
    read.sessionGroupsTimer = undefined;
    const groupsStream = read.sessionGroupsStream;
    read.sessionGroupsStream = undefined;
    void close(groupsStream);
    stopGroupedSessions(read);
  };
  cleanup(() => {
    alive = false;
    groupedConsumers.clear();
    for (const read of sources.values()) {
      void close(read.stream);
      stopBaka(read);
      stopSessionGroups(read);
    }
    sources.clear();
  });

  const loadProjects = async (read: RootRead) => {
    const root = rootClient(read.root.rootId);
    try {
      const projects: CatalogProject[] = [];
      let cursor: AgentProjectCursor | null = null;
      do {
        const page: AgentProjectsPage = await root.query('agent', 'projects', {
          kind: 'list' as const,
          cursor,
        });
        if (!owns(read)) return;
        if (page.kind !== 'projects') throw new UiError('Projects are unavailable.');
        if (page.next && page.next.after === cursor?.after)
          throw new UiError('Conversation paging did not advance. Refresh to continue.');
        projects.push(...page.projects);
        cursor = page.next ?? null;
      } while (cursor !== null);
      read.projects = projects;
    } catch (reason) {
      if (!owns(read)) return;
      read.projectError = reason;
    }
    publish();
  };

  const toMirroredSessions = (
    read: RootRead,
    items: MirrorSessions['sessions'],
    offset: number,
  ): CatalogSession[] => {
    const baseTime = read.mirrorSyncedAt ?? 0;
    const projectNames = read.mirrorProjectNames ?? new Map<string, string>();
    return items
      .filter((item) => item.kind === 'agent')
      .map((item, index) => ({
        id: item.sessionId,
        kind: item.kind,
        title: item.title,
        updatedAt: Math.max(0, baseTime - offset - index),
        pinned: false,
        activity: 'idle' as const,
        workspace: {
          path: (item.projectId ? projectNames.get(item.projectId) : undefined) ?? read.root.name,
          projectId: item.projectId,
          worktree: null,
        },
      }));
  };

  const loadMirrored = async (
    read: RootRead,
    readProjects: () => Promise<MirrorReply> = () => readMirror({ kind: 'projects' }),
  ) => {
    try {
      const projectsReply = await readProjects();
      if (!owns(read)) return;
      const projectNames = new Map<string, string>();
      const mirroredProjects: CatalogProject[] = [];
      if (projectsReply.kind === 'ready') {
        const value = projectsReply.value as MirrorProjects;
        for (const group of value.projects) {
          for (const checkout of group.checkouts) {
            if (checkout.rootId !== read.root.rootId) continue;
            projectNames.set(checkout.projectId, checkout.name);
            mirroredProjects.push({
              reference: { id: checkout.projectId },
              name: checkout.name,
              path: checkout.name,
              available: true,
              archived: false,
            });
            identities.set(
              checkoutKey(read.root.rootId, checkout.name),
              checkout.repoIdentity ?? null,
            );
          }
        }
      }
      read.mirrorProjectNames = projectNames;
      read.projects = mirroredProjects;

      let result = await mirrorPage(readMirror, {
        kind: 'sessions',
        rootId: read.root.rootId,
      });
      if (!owns(read)) return;
      if (result.reply.kind === 'changed') {
        result = await mirrorPage(readMirror, {
          kind: 'sessions',
          rootId: read.root.rootId,
        });
        if (!owns(read)) return;
      }
      if (result.reply.kind !== 'ready') {
        read.window = {
          headRevision: null,
          page: { after: null },
          sessions: new Map(),
          headCount: 0,
        };
        publish();
        return;
      }
      const value = result.reply.value as MirrorSessions;
      const coverage = value.coverage.find((item) => item.rootId === read.root.rootId);
      read.mirrorSyncedAt = coverage?.lastSyncedAtMs ?? Date.now();
      read.mirrorCursor = value.nextCursor;
      const sessions = toMirroredSessions(read, value.sessions, 0);
      read.window = {
        headRevision: null,
        page: { after: value.nextCursor != null ? 'mirror' : null },
        sessions: new Map(sessions.map((session) => [session.id, session])),
        headCount: sessions.length,
      };
      read.catalogError = undefined;
    } catch (reason) {
      if (owns(read)) read.catalogError = reason;
    }
    if (owns(read)) publish();
  };

  const watch = async (read: RootRead) => {
    try {
      for (let reconnects = 0; owns(read); ) {
        let stream: RootSubscription<AgentSessionPage> | undefined;
        try {
          stream = await rootClient(read.root.rootId).subscribe('catalog', listInput(read.filter));
          if (!owns(read)) {
            await close(stream);
            return;
          }
          read.stream = stream;
          while (owns(read)) {
            const page = await stream.next();
            if (!owns(read)) return;
            if (page === null) {
              if (reconnects < 5) {
                reconnects += 1;
                if (reconnects > 1)
                  await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
                break;
              }
              throw new UiError('Conversation updates ended. Refresh to reconnect.');
            }
            reconnects = 0;
            if (read.window?.headRevision === page.revision) continue;
            read.recentMentions = undefined;
            // Reassemble the currently visible page range before replacing the mounted
            // window, re-checking the live window count after every await so an in-flight
            // extension on the previous window cannot cause a shrink on swap.
            const targetCount = () =>
              read.window ? Math.min(extent(), read.window.sessions.size) : page.sessions.length;
            let tail = page;
            const rows = new Map(page.sessions.map((session) => [session.id, session]));
            const seenCursors = new Set<string>();
            while (rows.size < targetCount() && tail.after && !seenCursors.has(tail.after)) {
              if (read.window) {
                const updated =
                  tail === page
                    ? mergeMountedCatalogHead(
                        read.window.sessions,
                        tail.sessions,
                        read.window.headCount,
                      )
                    : updateMountedCatalogStatus(read.window.sessions, tail.sessions);
                if (tail === page) read.window.headCount = tail.sessions.length;
                if (updated) publish();
              }
              const cursor = tail.after;
              seenCursors.add(cursor);
              const next = await rootClient(read.root.rootId).query(
                'agent',
                'list',
                listInput(read.filter, { kind: 'after', cursor }),
              );
              if (!owns(read)) return;
              if (next.sessions.length === 0 || next.after === cursor) break;
              let added = 0;
              for (const session of next.sessions) {
                if (!rows.has(session.id)) added += 1;
                rows.set(session.id, session);
              }
              if (added === 0) break;
              tail = next;
            }
            read.window = {
              headRevision: page.revision,
              page: { after: tail.after },
              sessions: rows,
              headCount: page.sessions.length,
            };
            read.catalogError = undefined;
            read.cursors = seenCursors;
            publish();
          }
        } catch (reason) {
          if (!owns(read)) return;
          if (isObservationCancelled(reason) && reconnects < 5) {
            reconnects += 1;
            if (reconnects > 1)
              await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
            continue;
          }
          throw reason;
        } finally {
          if (stream && read.stream === stream) {
            read.stream = undefined;
            read.recentMentions = undefined;
            await close(stream);
          }
        }
      }
    } catch (reason) {
      if (owns(read)) {
        read.catalogError = reason;
        publish();
        checkConnections();
      }
    }
  };

  /**
   * Tracks the Baka's own session via an active_or_unread root query independent of the
   * sidebar's list filter (e.g. Archived) so running/waiting/failed Baka state is preserved.
   */
  const watchBakaSelf = (read: RootRead, sessionId: string) => {
    stopBakaSelf(read);
    read.bakaSelfSessionId = sessionId;
    read.bakaSelfRow = null;
    let delay = 250;
    const stillWatching = () => owns(read) && read.bakaSelfSessionId === sessionId;
    const client = rootClient(read.root.rootId);
    const selfQuery = {
      kind: 'agent' as const,
      filter: 'active_or_unread' as const,
      rootsOnly: true,
      includeArchived: false,
      scope: { kind: 'all' as const },
    };
    const connect = async () => {
      if (!stillWatching()) return;
      let stream: RootSubscription<AgentSessionPage> | undefined;
      let lastRevision: string | null = null;
      try {
        stream = await client.subscribe('catalog', {
          ...selfQuery,
          position: { kind: 'start' },
        });
        if (!stillWatching()) {
          void close(stream);
          return;
        }
        read.bakaSelfStream = stream;
        for (;;) {
          const page = await stream.next();
          if (!stillWatching() || page === null) break;
          delay = 250;
          if (page.revision === lastRevision) continue;
          try {
            let found = page.sessions.find((row) => row.id === sessionId) ?? null;
            let tail = page;
            const seenCursors = new Set<string>();
            while (!found && tail.after && !seenCursors.has(tail.after)) {
              seenCursors.add(tail.after);
              const next = await client.query('agent', 'list', {
                ...selfQuery,
                position: { kind: 'after', cursor: tail.after },
              });
              if (!stillWatching()) break;
              found = next.sessions.find((row) => row.id === sessionId) ?? null;
              if (next.sessions.length === 0 || next.after === tail.after) break;
              tail = next;
            }
            if (!stillWatching()) break;
            lastRevision = page.revision;
            read.bakaSelfRow = found && !found.archived ? found : null;
            publish();
          } catch {
            // Keep the previous Baka self snapshot until the next push.
          }
        }
      } catch {
        // Reconnect with bounded backoff while this Root remains active.
      } finally {
        if (stream && read.bakaSelfStream === stream) {
          read.bakaSelfStream = undefined;
        }
        await close(stream);
        if (stillWatching()) {
          read.bakaSelfTimer = setTimeout(() => void connect(), delay);
          delay = Math.min(delay * 2, 10_000);
        }
      }
    };
    void connect();
  };

  const watchBakaWorkers = (read: RootRead, sessionId: string) => {
    stopBakaWorkers(read);
    read.bakaWorkerSessionId = sessionId;
    read.bakaWorkers = [];
    let delay = 250;
    const stillWatching = () => owns(read) && read.bakaWorkerSessionId === sessionId;
    const client = rootClient(read.root.rootId);
    let excludeScheduled = Boolean(options?.desktopWorkbench);
    const workerQuery = () => ({
      kind: 'agent' as const,
      filter: options?.desktopWorkbench ? ('all' as const) : ('active' as const),
      includeArchived: false,
      ...(excludeScheduled && { excludeScheduled }),
      scope: { kind: 'children' as const, sessionId },
    });
    const connect = async () => {
      if (!stillWatching()) return;
      let stream: RootSubscription<AgentSessionPage> | undefined;
      let lastRevision: string | null = null;
      try {
        stream = await client.subscribe('catalog', {
          ...workerQuery(),
          position: { kind: 'start' },
        });
        if (!stillWatching()) {
          void close(stream);
          return;
        }
        read.bakaWorkerStream = stream;
        for (;;) {
          const page = await stream.next();
          if (!stillWatching() || page === null) break;
          delay = 250;
          if (page.revision === lastRevision) continue;
          try {
            const rows = await assembleChildren<AgentSession, AgentSessionPage>(
              page,
              (previous) => {
                if (!stillWatching()) {
                  return Promise.resolve({ ...previous, sessions: [], after: null });
                }
                return client.query('agent', 'list', {
                  ...workerQuery(),
                  position: {
                    kind: 'after',
                    cursor: previous.after!,
                  },
                });
              },
            );
            if (!stillWatching()) break;
            lastRevision = page.revision;
            read.bakaWorkers = rows;
            publish();
          } catch {
            // The catalog moved or a page read failed; keep the previous worker list until the next push.
          }
        }
      } catch (reason) {
        // A computer on an earlier version rejects the option; read it without.
        if (rejectsExcludeScheduled(reason)) excludeScheduled = false;
        // Reconnect with bounded backoff while this Root remains active.
      } finally {
        if (stream && read.bakaWorkerStream === stream) {
          read.bakaWorkerStream = undefined;
        }
        await close(stream);
        if (stillWatching()) {
          read.bakaWorkerTimer = setTimeout(() => void connect(), delay);
          delay = Math.min(delay * 2, 10_000);
        }
      }
    };
    void connect();
  };

  /**
   * Reuses trackWorkerProgress for remote/web roots so transient worker receipts
   * (e.g. 12s failed / retrying / blocked) match local Baka semantics without duplication.
   */
  const watchBakaReceipts = (read: RootRead, sessionId: string) => {
    stopBakaReceipts(read);
    read.bakaReceiptSessionId = sessionId;
    read.bakaWorkerReceipts = new Map();
    const stillWatching = () => owns(read) && read.bakaReceiptSessionId === sessionId;
    const client = rootClient(read.root.rootId);
    const tracker = trackWorkerProgress(
      (run) => client.query('agent', 'execution', run),
      () => {},
      (rows) => {
        if (!stillWatching()) return;
        read.bakaWorkerReceipts = rows;
        publish();
      },
    );
    read.bakaReceiptReset = () => tracker.reset();
    let delay = 250;
    const connect = async () => {
      if (!stillWatching()) return;
      let stream: RootSubscription<Output<'agent', 'watchWorkerProgress'>> | undefined;
      try {
        stream = await client.subscribe('watchWorkerProgress', { parentSessionId: sessionId });
        if (!stillWatching()) {
          void close(stream);
          return;
        }
        read.bakaReceiptStream = stream;
        for (;;) {
          const frame = await stream.next();
          if (!stillWatching() || frame === null) break;
          delay = 250;
          tracker.accept(frame);
        }
      } catch {
        // Reconnect with bounded backoff while this Root remains active.
      } finally {
        if (stream && read.bakaReceiptStream === stream) {
          read.bakaReceiptStream = undefined;
        }
        await close(stream);
        if (stillWatching()) {
          tracker.clearProgress();
          read.bakaReceiptTimer = setTimeout(() => void connect(), delay);
          delay = Math.min(delay * 2, 10_000);
        }
      }
    };
    void connect();
  };

  const watchBaka = (read: RootRead) => {
    let delay = 250;
    const connect = async () => {
      if (!owns(read)) return;
      let stream: RootSubscription<Output<'agent', 'watchBakaOutbox'>> | undefined;
      try {
        stream = await rootClient(read.root.rootId).subscribe('watchBakaOutbox', { limit: 0 });
        if (!owns(read)) {
          void close(stream);
          return;
        }
        read.bakaStream = stream;
        for (;;) {
          const frame = await stream.next();
          if (!owns(read) || frame === null) break;
          delay = 250;
          const nextBakaId = frame.isBaka ? (frame.sessionId ?? null) : null;
          const nextUnread = Boolean(
            frame.isBaka && nextBakaId && frame.through > frame.readThrough,
          );
          const nextUnreadThrough = nextUnread ? frame.through : null;
          const nextOpenChoices = frame.isBaka && nextBakaId ? (frame.openChoices ?? []) : [];
          const prevOpenChoices = read.bakaOpenChoices ?? [];
          const openChoicesChanged =
            prevOpenChoices.length !== nextOpenChoices.length ||
            prevOpenChoices.some(
              (item, idx) =>
                item.sequence !== nextOpenChoices[idx]?.sequence ||
                item.choices.id !== nextOpenChoices[idx]?.choices.id,
            );
          const readyChanged = !read.bakaReady || Boolean(read.bakaError);
          const idChanged = read.bakaSessionId !== nextBakaId;
          const activeId = frame.activeSessionId ?? null;
          const activeChanged = read.activeBakaSessionId !== activeId;
          const unreadChanged = read.bakaUnread !== nextUnread;
          const throughChanged = read.bakaUnreadThrough !== nextUnreadThrough;
          read.bakaReady = true;
          read.bakaError = false;
          read.bakaSessionId = nextBakaId;
          read.activeBakaSessionId = activeId;
          read.bakaUnread = nextUnread;
          read.bakaUnreadThrough = nextUnreadThrough;
          read.bakaOpenChoices = nextOpenChoices;
          if (idChanged) {
            if (nextBakaId && read.root.rootId !== excludedCatalogRootId()) {
              watchBakaSelf(read, nextBakaId);
              watchBakaWorkers(read, nextBakaId);
              if (!options?.desktopWorkbench) watchBakaReceipts(read, nextBakaId);
            } else {
              stopBakaSelf(read);
              stopBakaWorkers(read);
              stopBakaReceipts(read);
              read.bakaWorkers = [];
            }
          }
          if (
            readyChanged ||
            idChanged ||
            activeChanged ||
            unreadChanged ||
            throughChanged ||
            openChoicesChanged
          ) {
            publish();
          }
        }
      } catch {
        if (owns(read) && !read.bakaError) {
          read.bakaError = true;
          publish();
        }
      } finally {
        if (stream && read.bakaStream === stream) {
          read.bakaStream = undefined;
          if (owns(read) && read.activeBakaSessionId) {
            read.activeBakaSessionId = null;
            publish();
          }
        }
        await close(stream);
        if (owns(read)) {
          read.bakaTimer = setTimeout(() => void connect(), delay);
          delay = Math.min(delay * 2, 10_000);
        }
      }
    };
    void connect();
  };

  const syncGroupedSessions = (read: RootRead) => {
    const shouldRun =
      owns(read) &&
      !read.mirrored &&
      read.root.rootId !== excludedCatalogRootId() &&
      read.filter === 'all' &&
      groupedSessionsActive() &&
      (read.sessionGroups?.length ?? 0) > 0;
    if (!shouldRun) {
      const hadData = Boolean(read.groupedSessions?.size || read.groupedError !== undefined);
      stopGroupedSessions(read);
      read.groupedSessions = undefined;
      read.groupedError = undefined;
      if (hadData && owns(read)) publish();
      return;
    }
    if (read.groupedToken !== undefined) return;
    const token = {};
    read.groupedToken = token;
    let delay = 250;
    const client = rootClient(read.root.rootId);
    const stillNeeded = () =>
      owns(read) &&
      read.groupedToken === token &&
      !read.mirrored &&
      read.root.rootId !== excludedCatalogRootId() &&
      read.filter === 'all' &&
      groupedSessionsActive() &&
      (read.sessionGroups?.length ?? 0) > 0;
    const groupedQuery = (position: AgentSessionPosition = { kind: 'start' }) => ({
      kind: 'agent' as const,
      filter: 'all' as const,
      rootsOnly: false,
      scope: { kind: 'grouped' as const },
      position,
    });
    const connect = async () => {
      read.groupedTimer = undefined;
      if (!stillNeeded()) return;
      let stream: RootSubscription<AgentSessionPage> | undefined;
      try {
        stream = await client.subscribe('catalog', groupedQuery());
        if (!stillNeeded()) {
          await close(stream);
          return;
        }
        read.groupedStream = stream;
        let lastRevision: string | null = null;
        while (stillNeeded() && read.groupedStream === stream) {
          const page = await stream.next();
          if (!stillNeeded() || read.groupedStream !== stream) return;
          if (page === null) break;
          delay = 250;
          if (lastRevision === page.revision) continue;
          let tail = page;
          const rows = new Map(page.sessions.map((session) => [session.id, session]));
          const seenCursors = new Set<string>();
          while (tail.after && !seenCursors.has(tail.after)) {
            seenCursors.add(tail.after);
            const next = await client.query(
              'agent',
              'list',
              groupedQuery({ kind: 'after', cursor: tail.after }),
            );
            if (!stillNeeded() || read.groupedStream !== stream) return;
            if (next.sessions.length === 0 || next.after === tail.after) break;
            let added = 0;
            for (const session of next.sessions) {
              if (!rows.has(session.id)) added += 1;
              rows.set(session.id, session);
            }
            if (added === 0) break;
            tail = next;
          }
          lastRevision = page.revision;
          read.groupedSessions = rows;
          read.groupedError = undefined;
          publish();
        }
      } catch (reason) {
        if (stillNeeded()) {
          read.groupedError = reason;
          publish();
        }
      } finally {
        if (stream && read.groupedStream === stream) read.groupedStream = undefined;
        await close(stream);
        if (stillNeeded() && !read.groupedStream && !read.groupedTimer) {
          read.groupedTimer = setTimeout(() => void connect(), delay);
          delay = Math.min(delay * 2, 10_000);
        }
      }
    };
    void connect();
  };

  const watchSessionGroups = (read: RootRead) => {
    stopSessionGroups(read);
    const token = {};
    read.sessionGroupsToken = token;
    const ownsWatch = () => owns(read) && read.sessionGroupsToken === token && !read.mirrored;
    let delay = 250;
    const client = rootClient(read.root.rootId);
    const connect = async () => {
      read.sessionGroupsTimer = undefined;
      if (!ownsWatch()) return;
      let stream: RootSubscription<SessionGroupsView> | undefined;
      try {
        stream = await client.subscribe('watchSessionGroups', {});
        if (!ownsWatch()) {
          await close(stream);
          return;
        }
        read.sessionGroupsStream = stream;
        let lastRevision: string | null = null;
        while (ownsWatch() && read.sessionGroupsStream === stream) {
          const next = await stream.next();
          if (!ownsWatch() || read.sessionGroupsStream !== stream) return;
          if (next === null) break;
          delay = 250;
          if (lastRevision === next.revision && read.sessionGroupsLoaded) continue;
          lastRevision = next.revision;
          read.sessionGroups = next.groups;
          read.sessionGroupsLoaded = true;
          read.sessionGroupsError = undefined;
          syncGroupedSessions(read);
          publish();
        }
      } catch (reason) {
        if (ownsWatch()) {
          read.sessionGroupsError = reason;
          publish();
        }
      } finally {
        if (stream && read.sessionGroupsStream === stream) read.sessionGroupsStream = undefined;
        await close(stream);
        if (ownsWatch() && !read.sessionGroupsStream && !read.sessionGroupsTimer) {
          read.sessionGroupsTimer = setTimeout(() => void connect(), delay);
          delay = Math.min(delay * 2, 10_000);
        }
      }
    };
    void connect();
  };

  const stopRead = (read: RootRead) => {
    const stream = read.stream;
    read.stream = undefined;
    void close(stream);
    stopBaka(read);
    stopSessionGroups(read);
  };

  effect(() => {
    const version = restart();
    const isActive = active();
    const allRoots = isActive ? roots() : [];
    const connected = allRoots.filter((root) => root.connected && root.endpoints.includes('agent'));
    const currentFilter = filter();
    const mirrored =
      currentFilter === 'all'
        ? allRoots.filter(
            (root) => !root.connected && root.mirrored && root.state !== 'reconnecting',
          )
        : [];
    const desired = new Map<string, { key: string; root: RootInfo; mirrored: boolean }>();
    for (const root of connected) {
      desired.set(root.rootId, {
        key: JSON.stringify([version, currentFilter, false, root.admission ?? '', root.endpoints]),
        root,
        mirrored: false,
      });
    }
    for (const root of mirrored) {
      desired.set(root.rootId, {
        key: JSON.stringify([version, currentFilter, true]),
        root,
        mirrored: true,
      });
    }
    let changed = false;
    for (const [rootId, existing] of [...sources.entries()]) {
      const next = desired.get(rootId);
      if (!next || next.key !== existing.topologyKey) {
        sources.delete(rootId);
        stopRead(existing);
        changed = true;
      } else {
        existing.root = next.root;
      }
    }
    let batchProjects: Promise<MirrorReply> | null = null;
    const readBatchProjects = () => (batchProjects ??= readMirror({ kind: 'projects' }));
    for (const [rootId, entry] of desired) {
      if (sources.has(rootId)) continue;
      const read: RootRead = {
        root: entry.root,
        filter: currentFilter,
        mirrored: entry.mirrored,
        topologyKey: entry.key,
        cursors: new Set(),
      };
      sources.set(rootId, read);
      if (entry.mirrored) {
        void loadMirrored(read, readBatchProjects);
      } else if (rootId === excludedCatalogRootId()) {
        // Desktop local catalog and baka workers are owned by browsing / bakaWorkers;
        // keep only lightweight baka head and project metadata here.
        read.window = {
          headRevision: 'local',
          page: { after: null },
          sessions: new Map(),
          headCount: 0,
        };
        watchBaka(read);
        if (currentFilter === 'all') void loadProjects(read);
      } else {
        void watch(read);
        watchBaka(read);
        watchSessionGroups(read);
        if (currentFilter === 'all') void loadProjects(read);
      }
      changed = true;
    }
    if (changed) change.update((value) => value + 1);
  });

  const extend = async (read: RootRead) => {
    const previous = read.window;
    if (!previous?.page.after || read.extending === previous) return;
    read.extending = previous;
    const current = () => owns(read) && read.window === previous;
    if (previous.headRevision === null) {
      try {
        const { reply, restarted } = await mirrorPage(readMirror, {
          kind: 'sessions',
          rootId: read.root.rootId,
          cursor: read.mirrorCursor ?? undefined,
        });
        if (!current()) return;
        if (reply.kind !== 'ready') {
          read.mirrorCursor = null;
          read.window = {
            headRevision: null,
            page: { after: null },
            sessions: previous.sessions,
            headCount: previous.headCount,
          };
          return;
        }
        const value = reply.value as MirrorSessions;
        read.mirrorCursor = value.nextCursor;
        const sessions = restarted ? new Map<string, CatalogSession>() : previous.sessions;
        for (const session of toMirroredSessions(read, value.sessions, sessions.size))
          sessions.set(session.id, session);
        read.window = {
          headRevision: null,
          page: { after: value.nextCursor != null ? 'mirror' : null },
          sessions,
          headCount: restarted ? sessions.size : previous.headCount,
        };
      } catch (reason) {
        if (current()) read.catalogError = reason;
      } finally {
        if (read.extending === previous) read.extending = undefined;
        if (owns(read)) publish();
      }
      return;
    }
    const { after: cursor } = previous.page;
    try {
      const next = await rootClient(read.root.rootId).query(
        'agent',
        'list',
        listInput(read.filter, { kind: 'after', cursor }),
      );
      if (!current()) return;
      if (
        next.sessions.length === 0 ||
        next.after === cursor ||
        (next.after && read.cursors.has(next.after))
      )
        throw new UiError('Conversation paging did not advance. Refresh to continue.');
      read.cursors.add(cursor);
      for (const session of next.sessions) {
        if (!previous.sessions.has(session.id)) previous.sessions.set(session.id, session);
      }
      read.window = {
        headRevision: previous.headRevision,
        page: { after: next.after },
        sessions: previous.sessions,
        headCount: previous.headCount,
      };
    } catch (reason) {
      if (!current()) return;
      read.catalogError = reason;
    } finally {
      if (read.extending === previous) read.extending = undefined;
      if (owns(read)) publish();
    }
  };

  const recentMentions = async (rootId: string) => {
    const client = rootClient(rootId);
    const every = { ...listInput('all'), rootsOnly: false, titleQuery: '' };
    let input: typeof every & { excludeScheduled?: true } = { ...every, excludeScheduled: true };
    const head = await client.query('agent', 'list', input).catch((reason) => {
      if (!rejectsExcludeScheduled(reason)) throw reason;
      input = every;
      return client.query('agent', 'list', input);
    });
    if (!head.after) return { sessions: head.sessions, complete: true };
    try {
      const next = await client.query('agent', 'list', {
        ...input,
        position: { kind: 'after', cursor: head.after, revision: head.revision },
      });
      return { sessions: head.sessions.concat(next.sessions), complete: true };
    } catch (reason) {
      console.warn('Could not extend conversation references:', rootId, reason);
      return { sessions: head.sessions, complete: false };
    }
  };

  const merged = computed(() => {
    change();
    const scopedRoot = computerFilter();
    const activeSources = [...sources.values()].filter(
      (read) => scopedRoot === null || read.root.rootId === scopedRoot,
    );
    const loading = activeSources.some((read) => !read.window && !read.catalogError);
    const currentFilter = filter();
    const ready = activeSources.flatMap(
      ({ root, window, catalogError, bakaSessionId, bakaWorkers }) => {
        if (!window) return [];
        const loaded: CatalogSession[] = [...window.sessions.values()];
        const work =
          currentFilter === 'all' && options?.desktopWorkbench
            ? workForRoot(root.rootId)
            : undefined;
        const sessions = work
          ? mergeBakaChildren(loaded, bakaWorkers ?? [], work.native).filter(
              (row) => row.id !== bakaSessionId,
            )
          : currentFilter === 'all' && bakaSessionId
            ? loaded.filter(
                (row) =>
                  row.id !== bakaSessionId &&
                  row.parentSessionId !== bakaSessionId &&
                  !row.ancestorIds?.includes(bakaSessionId),
              )
            : loaded;
        return [{ rootId: root.rootId, sessions, after: catalogError ? null : window.page.after }];
      },
    );
    return loading
      ? { rows: [], waitingFor: null, hasMore: false, loading }
      : { ...mergeCatalogHeads(ready, extent()), loading };
  });
  effect(() => {
    const rootId = merged().waitingFor;
    if (rootId !== null) {
      const read = sources.get(rootId);
      if (read) void extend(read);
    }
  });

  function identifyCheckouts() {
    if (!alive || !active() || filter() !== 'all') return;
    const localId = excludedCatalogRootId();
    const candidates =
      localId !== null
        ? [
            ...merged().rows,
            ...localSessions().map((session) => ({
              ref: { rootId: localId, sessionId: session.id, kind: session.kind },
              session,
            })),
          ]
        : merged().rows;
    for (const { ref, session } of candidates) {
      const read = sources.get(ref.rootId);
      if (read?.mirrored) continue;
      const rawPath = checkoutPath(session);
      const projectPath =
        session.workspace.projectId != null
          ? (read?.projects?.find((project) => project.reference.id === session.workspace.projectId)
              ?.path ?? null)
          : null;
      const projectKey = projectPath !== null ? checkoutKey(ref.rootId, projectPath) : null;
      const key = checkoutKey(ref.rootId, rawPath);
      if (
        identities.has(key) ||
        inFlight.has(key) ||
        (projectKey !== null &&
          projectKey !== key &&
          (identities.get(projectKey) != null || inFlight.has(projectKey)))
      ) {
        continue;
      }
      inFlight.add(key);
      void rootClient(ref.rootId)
        .query('agent', 'gitRevisions', { sessionId: ref.sessionId })
        .then((result) => {
          const origin = result?.remotes.find(({ remote }) => remote === 'origin');
          const remote = origin ?? (result?.remotes.length === 1 ? result.remotes[0] : undefined);
          if (!alive) return;
          const identity = remote ? normalizeRepositoryIdentity(remote) : null;
          identities.set(key, identity);
          if (projectKey !== null && identity !== null) identities.set(projectKey, identity);
          for (const { path } of result?.worktrees ?? [])
            identities.set(checkoutKey(ref.rootId, path), identity);
        })
        .catch((reason) => {
          if (!alive) return;
          // Keep the checkout usable if its repository is unavailable on its Host.
          console.warn('Could not read checkout repository:', reason);
          identities.set(key, null);
        })
        .finally(() => {
          inFlight.delete(key);
          if (alive) publish();
        });
    }
  }
  effect(identifyCheckouts);

  const bakaStates = computed<ReadonlyMap<string, RootBakaState>>(() => {
    change();
    const map = new Map<string, RootBakaState>();
    for (const [rootId, read] of sources) {
      if (read.mirrored) continue;
      const workers = read.bakaWorkers ?? [];
      const bakaId = read.bakaSessionId ?? null;
      const bakaWindowRow =
        read.filter === 'all' && bakaId ? read.window?.sessions.get(bakaId) : undefined;
      const bakaRow = read.bakaSelfRow ?? bakaWindowRow;
      const hasUnreadSessionRow = Boolean(
        bakaRow && !bakaRow.archived && bakaRow.hasUnread && bakaRow.tailMessageId,
      );
      map.set(rootId, {
        ready: Boolean(read.bakaReady),
        sessionId: bakaId,
        activeSessionId: read.activeBakaSessionId ?? null,
        unread: Boolean(read.bakaUnread),
        unreadThrough: read.bakaUnread ? (read.bakaUnreadThrough ?? null) : null,
        hasUnreadSessionRow,
        openChoiceCount: read.bakaOpenChoices?.length ?? 0,
        openChoices: read.bakaOpenChoices ?? [],
        session: bakaRow && !bakaRow.archived ? bakaRow : null,
        activeWorkers: read.bakaWorkers ?? [],
        workers,
        workerReceipts: read.bakaWorkerReceipts ?? new Map(),
      });
    }
    return map;
  });

  const unreadReady = computed<boolean>(() => {
    change();
    const scopedRoot = computerFilter();
    const excluded = excludedCatalogRootId();
    for (const [rootId, read] of sources) {
      if (read.mirrored || rootId === excluded) continue;
      if (!read.root.connected || !read.root.endpoints.includes('agent')) continue;
      if (scopedRoot !== null && rootId !== scopedRoot) continue;
      if ((!read.window && !read.catalogError) || (!read.bakaReady && !read.bakaError))
        return false;
    }
    return true;
  });

  const unreadSessions = computed<readonly ScopedCatalogRow[]>(() => {
    change();
    const scopedRoot = computerFilter();
    const excluded = excludedCatalogRootId();
    const rows: ScopedCatalogRow[] = [];
    for (const [rootId, read] of sources) {
      if (read.mirrored || rootId === excluded || !read.window || !read.bakaReady) continue;
      if (!read.root.connected || !read.root.endpoints.includes('agent')) continue;
      if (scopedRoot !== null && rootId !== scopedRoot) continue;
      const eligible = collectUnread(
        [...read.window.sessions.values()],
        {
          isBaka: false,
          sessionId: read.bakaSessionId ?? null,
          through: 0,
          readThrough: 0,
        },
        options?.desktopWorkbench ? workForRoot(rootId)?.native : undefined,
      ).sessions;
      for (const session of eligible) {
        rows.push({
          ref: { rootId, sessionId: session.id, kind: session.kind },
          session,
        });
      }
    }
    return rows;
  });

  const groupedRows = computed<readonly ScopedCatalogRow[]>(() => {
    change();
    if (filter() !== 'all' || !groupedSessionsActive()) return [];
    const scopedRoot = computerFilter();
    const excluded = excludedCatalogRootId();
    const rows: ScopedCatalogRow[] = [];
    for (const [rootId, read] of sources) {
      if (read.mirrored || rootId === excluded || !read.groupedSessions?.size) continue;
      if (scopedRoot !== null && rootId !== scopedRoot) continue;
      const bakaSessionId = read.bakaSessionId;
      const snapshot = options?.desktopWorkbench ? workForRoot(rootId) : undefined;
      for (const session of read.groupedSessions.values()) {
        if (
          session.id === bakaSessionId ||
          hiddenInConversations(session, snapshot?.native) ||
          (!snapshot &&
            bakaSessionId &&
            (session.parentSessionId === bakaSessionId ||
              session.ancestorIds?.includes(bakaSessionId)))
        )
          continue;
        rows.push({
          ref: { rootId, sessionId: session.id, kind: session.kind },
          session,
        });
      }
    }
    return rows;
  });

  const sessionGroups = computed<ReadonlyMap<string, RootSessionGroupsState>>(() => {
    change();
    const excluded = excludedCatalogRootId();
    const map = new Map<string, RootSessionGroupsState>();
    for (const [rootId, read] of sources) {
      if (read.mirrored || rootId === excluded) continue;
      if (!read.root.connected || !read.root.endpoints.includes('agent')) continue;
      map.set(rootId, {
        groups: read.sessionGroups ?? [],
        loaded: Boolean(read.sessionGroupsLoaded),
        error: read.sessionGroupsError ?? read.groupedError,
      });
    }
    return map;
  });

  return {
    filter,
    merged,
    unreadReady,
    unreadSessions,
    bakaStates,
    groupedRows,
    sessionGroups,
    groups: computed(() => {
      change();
      if (filter() !== 'all') return [];
      const projects = new Map(
        [...sources].map(([rootId, read]) => [rootId, read.projects ?? []] as const),
      );
      const baseRows = merged().rows;
      const extraUnread = unreadSessions();
      let combined = baseRows;
      if (extraUnread.length > 0) {
        const seen = new Set(baseRows.map((row) => `${row.ref.rootId}\0${row.ref.sessionId}`));
        const missing = extraUnread.filter(
          (row) => !seen.has(`${row.ref.rootId}\0${row.ref.sessionId}`),
        );
        if (missing.length > 0) combined = [...baseRows, ...missing];
      }
      return groupLogicalProjects(combined, projects, identities);
    }),
    errors: computed(() => {
      change();
      return [...sources.values()].flatMap(({ root, catalogError, projectError }) =>
        [catalogError, projectError]
          .filter((reason) => reason !== undefined)
          .map((reason) => ({ root, reason })),
      );
    }),
    setFilter(next: AgentSessionFilter) {
      if (next !== filter()) {
        extent.set(PAGE_SIZE);
        filter.set(next);
      }
    },
    setComputerFilter(next: string | null) {
      if (next !== computerFilter()) {
        extent.set(PAGE_SIZE);
        computerFilter.set(next);
      }
    },
    acquireGroupedSessions(): () => void {
      const lease = Symbol('root-grouped-sessions');
      if (alive) {
        const wasEmpty = groupedConsumers.size === 0;
        groupedConsumers.add(lease);
        if (wasEmpty) {
          groupedSessionsActive.set(true);
          for (const read of sources.values()) {
            syncGroupedSessions(read);
          }
        }
      }
      let released = false;
      return () => {
        if (released) return;
        released = true;
        if (groupedConsumers.delete(lease) && groupedConsumers.size === 0) {
          groupedSessionsActive.set(false);
          for (const read of sources.values()) {
            syncGroupedSessions(read);
          }
        }
      };
    },
    more() {
      if (merged().hasMore && merged().waitingFor === null) extent.set(extent() + PAGE_SIZE);
    },
    async mentionWindow(rootId: string) {
      const read = sources.get(rootId);
      if (read?.mirrored) return { recent: [], mounted: [] };
      const local = rootId === excludedCatalogRootId();
      const pending = read?.recentMentions ?? recentMentions(rootId);
      const tracked = read && (read.stream || local);
      if (tracked) read.recentMentions = pending;
      let result;
      try {
        result = await pending;
        if (read && !owns(read)) return { recent: [], mounted: [] };
        const recent = tracked && read.recentMentions !== pending ? [] : result.sessions;
        if (read?.filter !== 'all') return { recent, mounted: [] };
        if (local)
          return { recent, mounted: mountedMentions(localSessions(), localGroupedSessions) };
        const window = read.window;
        return {
          recent,
          mounted: mountedMentions(
            window && window.headRevision !== null ? window.sessions.values() : [],
            read.groupedSessions?.values() ?? [],
          ),
        };
      } finally {
        if (!result?.complete && read?.recentMentions === pending) read.recentMentions = undefined;
      }
    },
    setLocalSessions(sessions: readonly AgentSession[], grouped: readonly AgentSession[]) {
      const id = excludedCatalogRootId();
      const local = id && sources.get(id);
      if (local && untracked(localSessions) !== sessions) local.recentMentions = undefined;
      localGroupedSessions = grouped;
      localSessions.set(sessions);
    },
    repoIdentity(rootId: string, path: string): string | null {
      change();
      return identities.get(checkoutKey(rootId, path)) ?? null;
    },
    refresh() {
      identities.clear();
      restart.set(restart() + 1);
    },
  };
}

export type RootCatalog = ReturnType<typeof createRootCatalog>;
