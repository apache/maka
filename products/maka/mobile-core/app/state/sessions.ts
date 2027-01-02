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

import { diagnosticTimers, recordStep } from './connectionDiagnostics';
import {
  activeChoices,
  bakaHead,
  type choiceRequest,
  type BakaHead,
  type ChoiceResult,
} from './bakaChoices';
import {
  activeBakaWorkError,
  applyBakaWorkError,
  applyBakaWorkSnapshot,
  indexManagedWorkItems,
  workMemberKey,
  type BakaWorkChangeInput,
  type BakaWorkHostState,
  type BakaWorkItemsSnapshot,
  type BakaWorkSessionMatch,
} from './bakaWorkItems';
import {
  cleanup,
  computed,
  effect,
  lifecycle,
  resource,
  signal,
  untracked,
  type Signal,
} from 'nsh';
import {
  hasAgentEndpoint,
  takeSessionHead,
  hostMutate,
  hostQuery,
  MutationNotSubmitted,
  MutationRejected,
  watchHost,
  onWatchAvailability,
  type HostWatch,
  type AgentBackendPreference,
  type AgentProject,
  type AgentSession,
  type AgentHistoryPage,
  type ServiceMethods,
  type AgentSessionPage,
  type AgentWorkspaceSelection,
} from '../bridge';
import {
  activeHostInfo,
  connectedHosts,
  hostById,
  isBootstrapped,
  retryDisconnectedHosts,
  savedHosts,
  scopedHosts,
  selectedScopeRootId,
  showToast,
} from './hostPool';
import { tr } from '../locale';
import {
  lookupInput,
  searchConversations,
  catalogWatchGate,
  mergeUnreadRows,
  isHiddenWorker,
  isUnreadChat,
  unreadCatalogReady,
  readConfirmation,
  type RemovalChoice,
} from './sessionCatalogCore';
import { previewHostGeneration, previewCatalogGeneration } from './previewEligibility';
import { roomComputer, type RoomComputer } from './roomInvite';
import { relatedSessionsModel } from './relatedSessions';
import { hapticNotification, hapticSelection } from './preferences';
import {
  catalogInput,
  listSessionPage,
  readCatalog,
  catalogHead,
  type CatalogWindow,
} from './sessionCatalog';

export interface ScopedSession {
  key: string;
  rootId: string;
  hostName: string;
  session: AgentSession;
}

interface SessionSnapshot {
  generation: number;
  catalog: CatalogWindow;
  items: ScopedSession[];
}

type SessionRetry =
  | { kind: 'failed'; extension: boolean; error: string }
  | { kind: 'interrupted'; extension: boolean };

type SessionWindow =
  | { kind: 'ready'; snapshot: SessionSnapshot }
  | { kind: 'extending'; snapshot: SessionSnapshot }
  | {
      kind: 'loadingHead';
      snapshot?: SessionSnapshot;
      retry?: SessionRetry;
      extend: boolean;
      explicit: boolean;
    }
  | (SessionRetry & { snapshot?: SessionSnapshot });

const sessionsByHost = signal<Record<string, SessionWindow>>({});
type BakaOutbox = ServiceMethods['agent']['bakaOutbox']['output'];
const bakasByHost = signal<Record<string, BakaHead>>({});
type Preferences = ServiceMethods['settings']['watchAssistantPreferences']['output'];
const appearanceSignal = () =>
  signal<{
    rootId: string;
    generation: number;
    avatar: Preferences['bakaAppearance']['avatar'];
  }>();

const homeAppearance = appearanceSignal();
const activitySlots = Array.from({ length: 3 }, () => ({
  root: signal<string>(),
  appearance: appearanceSignal(),
}));

export function selectActivityHosts(hosts: readonly { rootId: string }[]) {
  activitySlots.forEach(({ root }, index) => root.set(hosts[index]?.rootId));
}

export function activityAppearances() {
  const home = homeAppearance();
  return activitySlots.map(({ root, appearance }) => {
    const id = root();
    if (home && home.rootId === id) return home;
    const current = appearance();
    if (current?.rootId === id) return current;
  });
}

export function hostBakaAvatar(rootId: string) {
  const current = homeAppearance();
  if (current?.rootId === rootId && current.generation === activeHostInfo(rootId)?.generation)
    return current.avatar;
}

export function watchBakaAppearance(home: () => string | undefined) {
  watchAppearance(home, homeAppearance);
  for (const { root, appearance } of activitySlots) {
    watchAppearance(
      computed(() => (root() === home() ? undefined : root())),
      appearance,
    );
  }
}

function watchAppearance(
  selected: () => string | undefined,
  appearance: ReturnType<typeof appearanceSignal>,
) {
  effect(() => {
    const rootId = selected();
    if (!rootId) return;
    const generation = computed(() => {
      const connection = activeHostInfo(rootId);
      const head = bakasByHost()[rootId];
      if (
        connection?.endpoints.includes('settings') &&
        head?.enabled &&
        head.generation === connection.generation
      )
        return connection.generation;
    });
    effect(() => {
      const epoch = generation();
      if (epoch === undefined) return;
      const stop = watchHost<Preferences>(
        rootId,
        epoch,
        'bakaAppearance:' + rootId + ':' + ++subSeq,
        'watchAssistantPreferences',
        {},
        ({ bakaAppearance }) =>
          appearance.set({ rootId, generation: epoch, avatar: bakaAppearance.avatar }),
        (cause) => {
          appearance.set(undefined);
          console.warn('Could not watch Baka appearance', cause);
        },
        undefined,
        'settings',
      );
      onWatchAvailability(stop.setAvailable);
      cleanup(() => {
        stop();
        appearance.set(undefined);
      });
    });
  });
}

const bakaWorkItemsByHost = signal<Record<string, BakaWorkHostState>>({});
const knownBakaSessionsByHost = signal<Record<string, ReadonlySet<string>>>({});

export function rememberHostBakaSession(rootId: string, sessionId: string | null | undefined) {
  if (!sessionId) return;
  if (untracked(knownBakaSessionsByHost)[rootId]?.has(sessionId)) return;
  knownBakaSessionsByHost.update((prev) => {
    const next = new Set(prev[rootId]);
    next.add(sessionId);
    return { ...prev, [rootId]: next };
  });
}

function recordBakaWorkSnapshot(
  rootId: string,
  generation: number,
  snapshot: BakaWorkItemsSnapshot,
  source: 'query' | 'watch',
) {
  rememberHostBakaSession(rootId, snapshot.sessionId);
  bakaWorkItemsByHost.update((prev) => ({
    ...prev,
    [rootId]: applyBakaWorkSnapshot(prev[rootId], generation, snapshot, source),
  }));
}

function recordBakaWorkError(
  rootId: string,
  generation: number,
  cause: unknown,
  source: 'query' | 'watch',
) {
  const message = errorMessage(cause);
  bakaWorkItemsByHost.update((prev) => ({
    ...prev,
    [rootId]: applyBakaWorkError(prev[rootId], generation, message, source),
  }));
}

export function hostBakaWorkItems(rootId: string): BakaWorkItemsSnapshot | undefined {
  const entry = bakaWorkItemsByHost()[rootId];
  if (!entry || entry.generation !== activeHostInfo(rootId)?.generation) return undefined;
  return entry.snapshot;
}

export function hostBakaWorkError(rootId: string): string | null {
  const entry = bakaWorkItemsByHost()[rootId];
  if (!entry || entry.generation !== activeHostInfo(rootId)?.generation) return null;
  return activeBakaWorkError(entry);
}

export function retryHostBakaWorkItems(rootId: string) {
  const host = hostById(rootId);
  if (!host) return;
  void refreshHostSessions(rootId, host.hostName, 'retry');
}

const managedWorkBySession = computed(() => {
  const entries = bakaWorkItemsByHost();
  const snapshots: { managerRootId: string; items: BakaWorkItemsSnapshot['items'] }[] = [];
  for (const [managerRootId, entry] of Object.entries(entries)) {
    if (!entry.snapshot || entry.generation !== activeHostInfo(managerRootId)?.generation) continue;
    snapshots.push({ managerRootId, items: entry.snapshot.items });
  }
  return indexManagedWorkItems(snapshots, (rootId) => hasAgentEndpoint(activeHostInfo(rootId)));
});

export function islandWorkLookup() {
  const index = managedWorkBySession();
  const known = knownBakaSessionsByHost();
  const sources = bakaWorkItemsByHost();
  return (rootId: string, sessionId: string) => {
    if (known[rootId]?.has(sessionId)) return;
    const match = index.get(workMemberKey(rootId, sessionId));
    if (match && !activeBakaWorkError(sources[match.managerRootId])) return match;
  };
}

export function hostBakaWorkItemForSession(
  rootId: string,
  sessionId: string,
): BakaWorkSessionMatch | undefined {
  return managedWorkBySession().get(workMemberKey(rootId, sessionId));
}

export async function changeHostBakaWorkItem(
  rootId: string,
  input: BakaWorkChangeInput,
  generation = activeHostInfo(rootId)?.generation,
): Promise<{ id: string }> {
  return hostMutate<{ id: string }>('agent', 'changeBakaWorkItem', input, { rootId, generation });
}

export function bakaChoices(rootId: string, sessionId: string) {
  return activeChoices(bakasByHost()[rootId], sessionId, activeHostInfo(rootId)?.generation);
}

const pendingChoices = new Set<string>();

export async function settleBakaChoice(
  rootId: string,
  generation: number,
  request: NonNullable<ReturnType<typeof choiceRequest>>,
) {
  const { sessionId, sequence, choiceId } = request.input;
  const key = JSON.stringify([rootId, generation, sessionId, sequence]);
  const current = () =>
    activeHostInfo(rootId)?.generation === generation &&
    bakaChoices(rootId, sessionId).some(
      (card) => card.sequence === sequence && card.choices.id === choiceId,
    );
  if (pendingChoices.has(key) || !current()) return;
  pendingChoices.add(key);
  try {
    const result = await hostMutate<ChoiceResult>(
      'agent',
      request.method,
      { ...request.input },
      { rootId, generation },
    );
    if (
      activeHostInfo(rootId)?.generation !== generation ||
      bakasByHost()[rootId]?.activeSessionId !== sessionId
    )
      return;
    if (result.kind !== 'rejected' && current()) {
      bakasByHost.update((hosts) => {
        const head = hosts[rootId]!;
        return {
          ...hosts,
          [rootId]: {
            ...head,
            openChoices: head.openChoices?.filter(
              (card) => card.sequence !== result.sequence || card.choices.id !== result.choiceId,
            ),
          },
        };
      });
    }
    return result;
  } finally {
    pendingChoices.delete(key);
  }
}

export function isHostBakaSession(rootId: string, sessionId: string): boolean {
  return bakasByHost()[rootId]?.sessionId === sessionId;
}

export function isKnownHostBakaSession(rootId: string, sessionId: string): boolean {
  return (
    isHostBakaSession(rootId, sessionId) || !!knownBakaSessionsByHost()[rootId]?.has(sessionId)
  );
}

// A missing live head is unknown; a live head without an active session needs an explicit open.
export function activeHostBakaSessionId(rootId: string) {
  const head = bakasByHost()[rootId];
  if (!head || head.generation !== activeHostInfo(rootId)?.generation) return;
  return head.activeSessionId ?? null;
}

export const connectedBakas = computed(() =>
  connectedHosts()
    .filter(({ connection }) => hasAgentEndpoint(connection))
    .map(({ host, connection }) => {
      const { rootId, hostName } = host;
      const outbox = bakasByHost()[rootId];
      const pending = pendingHeads()[rootId];
      const live =
        outbox?.sessionId && pending?.generation === connection.generation
          ? pending.page.sessions.find((s) => s.id === outbox.sessionId)
          : undefined;
      const session = live
        ? { key: rootId + '::' + live.id, rootId, hostName, session: live }
        : outbox?.sessionId
          ? findScopedSession(rootId, outbox.sessionId)
          : undefined;
      const unread =
        (outbox?.through ?? 0) > (outbox?.readThrough ?? 0) || !!session?.session.hasUnread;
      return { host, generation: connection.generation, outbox, session, unread };
    }),
);

export const scopedBakas = computed(() => {
  const scope = selectedScopeRootId();
  return scope === null
    ? connectedBakas()
    : connectedBakas().filter(({ host }) => host.rootId === scope);
});

export async function markHostBakaRead(target: {
  rootId: string;
  generation: number;
  sessionId: string;
  through?: number;
  messageId?: string | null;
}) {
  const { rootId, generation, sessionId, through, messageId } = target;
  await Promise.all([
    through && hostMutate('agent', 'markBakaRead', { sessionId, through }, { rootId, generation }),
    messageId && markSessionRead(rootId, generation, sessionId, messageId),
  ]);
}

export async function openHostBaka(
  rootId: string,
  hostName: string,
  generation = activeHostInfo(rootId)?.generation,
): Promise<ScopedSession> {
  const sub = activeSubscriptions.get(rootId);
  if (sub && sub.connectionGeneration === generation && sub.restartingBaka) {
    const item = await sub.restartingBaka;
    if (
      activeSubscriptions.get(rootId) === sub &&
      activeHostBakaSessionId(rootId) === item.session.id
    )
      return item;
  }
  return requestHostBaka(rootId, hostName, generation);
}

async function requestHostBaka(
  rootId: string,
  hostName: string,
  generation: number | undefined,
): Promise<ScopedSession> {
  const previous = untracked(bakasByHost)[rootId];
  const result = await hostMutate<ServiceMethods['agent']['openBaka']['output']>(
    'agent',
    'openBaka',
    {},
    { rootId, generation },
  );
  if (result.kind !== 'opened')
    throw new Error(tr('Could not open the conversation.'), { cause: result.reason });
  rememberHostBakaSession(rootId, result.sessionId);
  const [observed] = await Promise.all([
    hostQuery<{ session: AgentSession }>(
      'agent',
      'observe',
      { sessionId: result.sessionId },
      rootId,
      generation,
    ),
    refreshHostSessions(rootId, hostName, 'mutation'),
  ]);
  // A failed refresh must not send Home back to the pre-open head. Keep newer watch events.
  const heads = untracked(bakasByHost);
  if (
    previous?.activeSessionId &&
    previous.generation === generation &&
    previous.activeSessionId !== result.sessionId &&
    heads[rootId] === previous
  ) {
    const { [rootId]: _, ...rest } = heads;
    bakasByHost.set(rest);
  }
  return { key: rootId + '::' + result.sessionId, rootId, hostName, session: observed.session };
}

export async function restartHostBaka(
  target: {
    rootId: string;
    hostName: string;
    generation: number;
    sessionId: string;
    expectedRevision: AgentSession['revision'];
  },
  stillCurrent: () => boolean,
): Promise<ScopedSession> {
  const { rootId, hostName, generation, sessionId, expectedRevision } = target;
  // Only an unscoped head identifies the session openBaka would reuse.
  const head = await hostQuery<BakaOutbox>('agent', 'bakaOutbox', { limit: 0 }, rootId, generation);
  if (!stillCurrent() || head.activeSessionId !== sessionId)
    throw new Error(tr('Refresh and try again.'));
  const result = await submitSessionChange(rootId, generation, {
    sessionId,
    expectedRevision,
    action: 'archive',
  });
  if (result.kind === 'rejected') throw new Error(changeRejection(result.reason, false));
  if (result.kind !== 'changed' || result.session.id !== sessionId || !result.session.archived)
    throw new Error(tr('Refresh and try again.'));
  rememberHostBakaSession(rootId, sessionId);
  const sub = activeSubscriptions.get(rootId);
  // Publish the operation before openBaka can wake Home via the outbox watch or refresh.
  const opening = Promise.resolve().then(async () => {
    const next = await requestHostBaka(rootId, hostName, generation);
    if (next.session.id === sessionId || next.session.archived)
      throw new Error(tr('Could not open the conversation.'));
    return next;
  });
  if (sub && sub.connectionGeneration === generation) sub.restartingBaka = opening;
  try {
    return await opening;
  } catch (cause) {
    throw new Error(tr('Conversation archived') + ' · ' + errorMessage(cause), { cause });
  } finally {
    if (sub?.restartingBaka === opening) sub.restartingBaka = undefined;
  }
}

const searchQuery = signal('');
const showArchived = signal(false);

interface SessionSubscription {
  connectionGeneration: number;
  stopCatalog?: HostWatch;
  catalogWatchError: Signal<string | null>;
  stopBaka: HostWatch;
  stopBakaWork: HostWatch;
  headRequest?: { watchRevision?: string };
  bakaRequest?: object;
  bakaWorkRequest?: object;
  restartingBaka?: Promise<ScopedSession>;
  roomsRequest?: { computer: RoomComputer };
}

interface CatalogHead {
  generation: number;
  page: AgentSessionPage;
}

const activeSubscriptions = new Map<string, SessionSubscription>();
const pendingHeads = signal<Partial<Record<string, CatalogHead>>>({});

function dropPendingHead(rootId: string) {
  pendingHeads.update((previous) => {
    if (!Object.hasOwn(previous, rootId)) return previous;
    const next = { ...previous };
    delete next[rootId];
    return next;
  });
}

let browsingScope: string | undefined;

function publishPendingHead(rootId: string) {
  const head = pendingHeads()[rootId];
  if (!head) return;
  dropPendingHead(rootId);
  const host = hostById(rootId);
  if (host) applySessionPage(rootId, host.hostName, head);
}

export function setCatalogBrowsing(awayFromTop: boolean) {
  const scope = awayFromTop ? (selectedScopeRootId() ?? 'all') : undefined;
  if (scope === browsingScope) return;
  browsingScope = scope;
  for (const rootId of Object.keys(pendingHeads()))
    if (scope !== 'all' && rootId !== scope) publishPendingHead(rootId);
}

export function catalogHeadDeferred(rootId: string) {
  return Object.hasOwn(pendingHeads(), rootId);
}

let subSeq = 0;
let initialized = false;

export const sessionSearchQuery = () => searchQuery();
export const showingArchivedSessions = () => showArchived();

export function setSessionSearchQuery(q: string) {
  searchQuery.set(q);
}

export function setShowingArchivedSessions(archived: boolean) {
  if (showArchived() === archived) return;
  pendingHeads.set({});
  for (const sub of activeSubscriptions.values()) sub.headRequest = undefined;
  sessionsByHost.set({});
  showArchived.set(archived);
  void refreshAllSessions();
}

const compareIds = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);

function compareSessionHeads(a: ScopedSession, b: ScopedSession) {
  return (
    Number(Boolean(b.session.pinned)) - Number(Boolean(a.session.pinned)) ||
    (b.session.updatedAt ?? 0) - (a.session.updatedAt ?? 0) ||
    compareIds(a.session.id, b.session.id) ||
    compareIds(a.rootId, b.rootId)
  );
}

const scopedCatalog = computed(() => {
  const hosts = scopedHosts();
  const windows = sessionsByHost();
  let hasHead = false;
  let partial = false;
  const heads = hosts.flatMap(({ rootId, hostName }) => {
    const connection = activeHostInfo(rootId);
    const snapshot = windows[rootId]?.snapshot;
    if (connection && !hasAgentEndpoint(connection) && !snapshot) return [];
    hasHead ||= snapshot !== undefined;
    partial ||=
      !snapshot ||
      !hasAgentEndpoint(connection) ||
      hostSessionSync(rootId).kind !== 'idle' ||
      snapshot.catalog.after !== null;
    return snapshot?.items.length ? [{ hostName, items: snapshot.items, index: 0 }] : [];
  });
  const rows: ScopedSession[] = [];
  // Retain each Host's cursor order even when its next head is unknown.
  while (heads.length > 0) {
    let winner = 0;
    for (let source = 1; source < heads.length; source++) {
      const a = heads[source];
      const b = heads[winner];
      if (compareSessionHeads(a.items[a.index], b.items[b.index]) < 0) winner = source;
    }
    const head = heads[winner];
    const item = head.items[head.index++];
    rows.push(item.hostName === head.hostName ? item : { ...item, hostName: head.hostName });
    if (head.index === head.items.length) heads.splice(winner, 1);
  }
  return { rows, complete: hasHead && !partial };
});

export const scopedCatalogComplete = computed(() => scopedCatalog().complete);

export const catalogSessions = computed(() => {
  const archived = showArchived();
  const bakas = bakasByHost();
  return scopedCatalog().rows.filter(
    ({ rootId, session }) =>
      bakas[rootId]?.sessionId !== session.id &&
      Boolean(session.archived) === archived &&
      !isHiddenWorker(hostBakaWorkItemForSession(rootId, session.id)),
  );
});

type UnreadPage = { generation: number } & (
  | { kind: 'syncing'; items?: ScopedSession[] }
  | { kind: 'failed'; error: string; items?: ScopedSession[] }
  | { kind: 'idle'; items: ScopedSession[] }
);

export function watchUnreadChats(enabled: () => boolean, active: () => boolean) {
  const pages = signal(new Map<string, UnreadPage>());
  const watches = new Map<
    string,
    {
      generation: number;
      hostName: string;
      stop: () => void;
      setAvailable: (value: boolean) => void;
      pause: () => void;
      resume: () => void;
    }
  >();
  let batchActive = false;
  let available = false;
  const roots = computed(
    () =>
      scopedHosts().flatMap(({ rootId, hostName }) => {
        const host = activeHostInfo(rootId);
        return host && hasAgentEndpoint(host)
          ? [{ rootId, hostName, generation: host.generation }]
          : [];
      }),
    { equals: (a, b) => JSON.stringify(a) === JSON.stringify(b) },
  );
  const start = ({
    rootId,
    hostName,
    generation,
  }: {
    rootId: string;
    hostName: string;
    generation: number;
  }) => {
    let request = 0;
    let stopped = false;
    const publish = (page: UnreadPage) => pages.update((prev) => new Map(prev).set(rootId, page));
    const retained = () => pages().get(rootId)?.items;
    publish({ generation, kind: 'syncing', items: retained() });
    const fail = (cause: unknown) => {
      if (stopped) return;
      request++;
      gate.reset();
      publish({ generation, kind: 'failed', error: errorMessage(cause), items: retained() });
    };
    const gate = catalogWatchGate((page: AgentSessionPage) => {
      if (stopped || activeHostInfo(rootId)?.generation !== generation) return;
      const id = ++request;
      if (page.after != null) publish({ generation, kind: 'syncing', items: retained() });
      const current = () =>
        !stopped && id === request && activeHostInfo(rootId)?.generation === generation;
      void readCatalog(rootId, 'active_or_unread', current, { kind: 'head', page }).then(
        (catalog) => {
          if (!catalog || !current()) return;
          gate.complete(catalog.revision);
          const { items } = sessionSnapshot(rootId, hostName, generation, catalog);
          publish({ generation, kind: 'idle', items });
        },
        (cause) => {
          if (current()) fail(cause);
        },
      );
    });
    if (batchActive) gate.pause();
    const watch = watchHost<AgentSessionPage>(
      rootId,
      generation,
      'unread:' + ++subSeq,
      'catalog',
      catalogInput('active_or_unread'),
      (page) => {
        if (!stopped && activeHostInfo(rootId)?.generation === generation) gate.receive(page);
      },
      fail,
    );
    watch.setAvailable(available);
    watches.set(rootId, {
      generation,
      hostName,
      setAvailable: watch.setAvailable,
      pause: gate.pause,
      resume: gate.resume,
      stop: () => {
        stopped = true;
        request++;
        watch();
      },
    });
  };
  onWatchAvailability((value) => {
    available = value;
    for (const watch of watches.values()) watch.setAvailable(value);
  });
  effect(() => {
    const targets = roots();
    const scoped = new Set(scopedHosts().map(({ rootId }) => rootId));
    const inUnread = enabled();
    const watching = inUnread && active();
    const agentless = new Set(
      scopedHosts()
        .filter(({ rootId }) => {
          const host = activeHostInfo(rootId);
          return host && !hasAgentEndpoint(host);
        })
        .map(({ rootId }) => rootId),
    );
    untracked(() => {
      pages.update((prev) =>
        inUnread
          ? new Map([...prev].filter(([rootId]) => scoped.has(rootId) && !agentless.has(rootId)))
          : new Map(),
      );
      for (const [rootId, watch] of watches) {
        const target = targets.find((item) => item.rootId === rootId);
        if (
          !watching ||
          !target ||
          target.generation !== watch.generation ||
          target.hostName !== watch.hostName
        ) {
          watch.stop();
          watches.delete(rootId);
        }
      }
      if (watching) for (const target of targets) if (!watches.has(target.rootId)) start(target);
    });
  });
  cleanup(() => {
    for (const watch of watches.values()) watch.stop();
  });
  const rows = computed(() => {
    const base = catalogSessions();
    if (!enabled()) return base;
    const scoped = new Set(scopedHosts().map(({ rootId }) => rootId));
    const loaded = new Map<string, ScopedSession[]>();
    for (const { rootId } of scopedHosts()) {
      if (activeHostInfo(rootId)) loaded.set(rootId, []);
    }
    for (const [rootId, page] of pages()) {
      const host = activeHostInfo(rootId);
      if (scoped.has(rootId) && page.items && (!host || hasAgentEndpoint(host)))
        loaded.set(
          rootId,
          page.items.filter(
            ({ rootId, session }) =>
              isUnreadChat(session) &&
              !isHiddenWorker(hostBakaWorkItemForSession(rootId, session.id)),
          ),
        );
    }
    return mergeUnreadRows(base, loaded)
      .filter(({ rootId, session }) => !isKnownHostBakaSession(rootId, session.id))
      .sort(compareSessionHeads);
  });
  return {
    rows,
    sync: (rootId: string) => {
      const host = activeHostInfo(rootId);
      const page = pages().get(rootId);
      return host && hasAgentEndpoint(host) && page?.generation === host.generation
        ? page
        : { kind: 'idle' as const };
    },
    ready: () =>
      unreadCatalogReady(
        scopedHosts().map(({ rootId }) => {
          const host = activeHostInfo(rootId);
          return host
            ? {
                generation: host.generation,
                hasAgent: hasAgentEndpoint(host),
                page: pages().get(rootId),
              }
            : null;
        }),
      ),
    retry: (rootId?: string) => {
      for (const target of roots()) {
        if (rootId && target.rootId !== rootId) continue;
        watches.get(target.rootId)?.stop();
        watches.delete(target.rootId);
        if (enabled() && active()) start(target);
      }
    },
    pause: () => {
      batchActive = true;
      for (const watch of watches.values()) watch.pause();
    },
    resume: () => {
      batchActive = false;
      for (const watch of watches.values()) watch.resume();
    },
  };
}

export const runningChats = computed(() => {
  if (showArchived()) return [];
  return connectedHosts()
    .flatMap(({ host: { rootId, hostName }, connection }) => {
      // The visible list can be frozen while reading. Never mix its suffix with a newer head.
      const pending = pendingHeads()[rootId];
      const snapshot = sessionsByHost()[rootId]?.snapshot;
      const head = pending ?? snapshot;
      if (
        !hasAgentEndpoint(connection) ||
        head?.generation !== connection.generation ||
        hostSessionSync(rootId).kind === 'failed'
      )
        return [];
      const { sessions } = 'page' in head ? head.page : head.catalog;
      const bakaSessionId = bakasByHost()[rootId]?.sessionId;
      const rows: ScopedSession[] = [];
      for (const session of sessions) {
        if (
          session.id === bakaSessionId ||
          session.archived ||
          chatSection({ session }) !== 'working'
        )
          continue;
        rows.push({ key: rootId + '::' + session.id, rootId, hostName, session });
      }
      return rows;
    })
    .sort(compareSessionHeads);
});

export async function findRoomAgents(rootId: string, title: string, generation: number) {
  const page = await hostQuery<AgentSessionPage>(
    'agent',
    'list',
    lookupInput('agent', title),
    rootId,
    generation,
  );
  return page.sessions.filter((session) => session.homeRoom);
}

export function roomInviteCandidates(rootId: () => string | undefined) {
  const query = signal('');
  const page = resource(
    () => {
      const root = rootId();
      if (!root) return;
      const generation = activeHostInfo(root)?.generation;
      if (generation !== undefined) return { root, generation, title: query().trim() };
    },
    async ({ root, generation, title }) =>
      (
        await searchConversations(
          (input) => hostQuery<AgentSessionPage>('agent', 'list', { ...input }, root, generation),
          'agent',
          title,
        )
      ).sessions.filter((session) => session.homeRoom),
  );
  const agents = computed(() => {
    const root = rootId();
    if (!root) return [];
    const title = query().trim().toLowerCase();
    const visible = hostSessions(root)
      .map(({ session }) => session)
      .filter(
        (session) =>
          session.kind === 'agent' &&
          !session.archived &&
          session.title.toLowerCase().includes(title),
      );
    const merged = new Map(visible.map((session) => [session.id, session]));
    if (page.state() === 'ready') {
      for (const session of page()!) {
        if (!merged.has(session.id)) merged.set(session.id, session);
      }
    }
    return [...merged.values()];
  });
  return { query, agents, error: page.error };
}

export function filteredSessions(
  rows: ScopedSession[],
  projectName: (item: ScopedSession) => string | undefined,
) {
  const q = searchQuery().trim().toLowerCase();
  if (!q) return rows;
  return rows.filter((item) => {
    const hay = [
      item.session.title,
      item.session.workspace?.path ?? '',
      item.hostName,
      projectName(item),
    ]
      .join(' ')
      .toLowerCase();
    return hay.includes(q);
  });
}

export function chatSection({ session }: Pick<ScopedSession, 'session'>) {
  if (session.activity === 'waiting') return 'attention';
  if (session.activity === 'working' || session.hasActiveChildren) return 'working';
  return session.pinned && !session.archived ? 'pinned' : 'recent';
}

export function mentionDirectory(rootId: string, generation: number) {
  const baka = bakasByHost()[rootId];
  const snapshot = sessionsByHost()[rootId]?.snapshot;
  return {
    bakaId: baka?.generation === generation ? baka.sessionId : undefined,
    items: snapshot?.generation === generation ? snapshot.items : [],
  };
}

export function hostSessions(rootId: string): readonly ScopedSession[] {
  return sessionsByHost()[rootId]?.snapshot?.items ?? [];
}

export function findScopedSession(rootId: string, sessionId: string): ScopedSession | undefined {
  return hostSessions(rootId).find((s) => s.session.id === sessionId);
}

async function submitRead(
  rootId: string,
  generation: number,
  sessionId: string,
  messageId: string,
) {
  const result = await hostMutate<ServiceMethods['agent']['markRead']['output']>(
    'agent',
    'markRead',
    { sessionId, messageId },
    { rootId, generation },
  );
  return readConfirmation(result, sessionId, messageId);
}

function applyReadConfirmations(
  rootId: string,
  generation: number,
  confirmed: ReadonlyMap<string, string>,
) {
  if (!confirmed.size || activeHostInfo(rootId)?.generation !== generation) return;
  const window = sessionsByHost()[rootId];
  const snapshot = window?.snapshot;
  if (!snapshot || snapshot.generation !== generation || window.kind === 'extending') return;
  let sessions: typeof snapshot.catalog.sessions | undefined;
  let items: typeof snapshot.items | undefined;
  for (let index = 0; index < snapshot.catalog.sessions.length; index++) {
    const row = snapshot.catalog.sessions[index];
    const messageId = confirmed.get(row.id);
    if (!messageId || !row.hasUnread || row.tailMessageId !== messageId) continue;
    sessions ??= snapshot.catalog.sessions.slice();
    items ??= snapshot.items.slice();
    sessions[index] = { ...row, hasUnread: false, lastReadMessageId: messageId };
    items[index] = { ...items[index], session: sessions[index] };
  }
  if (sessions && items)
    setWindow(rootId, {
      ...window,
      snapshot: { generation, items, catalog: { ...snapshot.catalog, sessions } },
    });
}

export async function markSessionRead(
  rootId: string,
  generation: number,
  sessionId: string,
  messageId: string,
) {
  if (await submitRead(rootId, generation, sessionId, messageId))
    applyReadConfirmations(rootId, generation, new Map([[sessionId, messageId]]));
}

export async function markSessionsRead(
  rootId: string,
  generation: number,
  messages: readonly { sessionId: string; messageId: string }[],
) {
  const confirmed = new Map<string, string>();
  let next = 0;
  let failed = false;
  await Promise.all(
    Array.from({ length: Math.min(4, messages.length) }, async () => {
      while (next < messages.length) {
        if (activeHostInfo(rootId)?.generation !== generation) {
          failed = true;
          return;
        }
        const { sessionId, messageId } = messages[next++];
        try {
          if (await submitRead(rootId, generation, sessionId, messageId))
            confirmed.set(sessionId, messageId);
        } catch (cause) {
          failed = true;
          console.warn('Could not mark chat as read', cause);
        }
      }
    }),
  );
  applyReadConfirmations(rootId, generation, confirmed);
  return !failed && activeHostInfo(rootId)?.generation === generation;
}

const sessionFilter = () => (showArchived() ? 'archived' : 'all');

function setWindow(rootId: string, window: SessionWindow) {
  sessionsByHost.update((prev) => ({ ...prev, [rootId]: window }));
}

function pendingRetry(window?: SessionWindow) {
  if (window?.kind === 'loadingHead') return window.retry;
  if (window?.kind === 'failed' || window?.kind === 'interrupted') return window;
}

function sessionSnapshot(
  rootId: string,
  hostName: string,
  generation: number,
  catalog: CatalogWindow,
): SessionSnapshot {
  return {
    generation,
    catalog,
    items: catalog.sessions.map((session) => ({
      key: rootId + '::' + session.id,
      rootId,
      hostName,
      session,
    })),
  };
}

async function extendSessionWindow(rootId: string, hostName: string, snapshot: SessionSnapshot) {
  const sub = activeSubscriptions.get(rootId);
  if (!sub || activeHostInfo(rootId)?.generation !== sub.connectionGeneration) return;
  const window = { kind: 'extending', snapshot } as const;
  setWindow(rootId, window);
  const current = () =>
    sessionsByHost()[rootId] === window &&
    activeHostInfo(rootId)?.generation === sub.connectionGeneration;
  try {
    const catalog = await readCatalog(rootId, sessionFilter(), current, {
      kind: 'extend',
      window: snapshot.catalog,
    });
    if (!catalog || !current()) return;
    if (catalog.revision !== snapshot.catalog.revision) sub.headRequest = undefined;
    setWindow(rootId, {
      kind: 'ready',
      snapshot: sessionSnapshot(rootId, hostName, sub.connectionGeneration, catalog),
    });
  } catch (cause) {
    if (current())
      setWindow(rootId, { kind: 'failed', snapshot, extension: true, error: errorMessage(cause) });
  }
}

export function watchSideQuestions(
  item: ScopedSession,
  enabled: () => boolean,
  active: () => boolean,
) {
  return watchRelatedSessions(item.rootId, item.session.id, enabled, 'side_questions', active);
}

export function watchRelatedSessions(
  rootId: string,
  sessionId: string,
  enabled: () => boolean,
  kind: 'children' | 'side_questions',
  active = enabled,
) {
  const sessions = signal<AgentSession[] | null>(null);
  const error = signal<string | null>(null);
  const scope = { kind, sessionId } as const;
  const model = relatedSessionsModel(scope);
  const connectedGeneration = computed(() => activeHostInfo(rootId)?.generation);
  effect(() => {
    const generation = connectedGeneration();
    const reset = model.connect(generation);
    if (reset !== undefined) sessions.set(reset);
    if (!enabled() || generation == null) return;
    error.set(null);
    const watch = model.start();
    const report = (cause: unknown) => {
      console.warn('Could not load related conversations', kind, cause);
      error.set(kind === 'children' ? errorMessage(cause) : tr('Could not load side questions'));
    };
    const stop = watchHost<AgentSessionPage>(
      rootId,
      generation,
      kind + ':' + rootId + ':' + ++subSeq,
      'catalog',
      catalogInput('all', undefined, scope),
      (page) => {
        const request = model.receive(watch, page.revision, activeHostInfo(rootId)?.generation);
        if (!request) return;
        const current = () => model.current(watch, request, activeHostInfo(rootId)?.generation);
        void readCatalog(rootId, 'all', current, { kind: 'head', page }, scope).then(
          (catalog) => {
            if (!catalog) return;
            const rows = model.complete(
              watch,
              request,
              activeHostInfo(rootId)?.generation,
              catalog.sessions,
            );
            if (rows === undefined) return;
            sessions.set(rows);
            error.set(null);
          },
          (cause) => {
            if (model.fail(watch, request, activeHostInfo(rootId)?.generation)) report(cause);
          },
        );
      },
      (cause) => {
        if (model.fail(watch, undefined, activeHostInfo(rootId)?.generation)) report(cause);
      },
    );
    onWatchAvailability(stop.setAvailable, active);
    cleanup(() => {
      model.stop(watch);
      stop();
    });
  });
  return { sessions, error };
}

const errorMessage = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));

function applySessionPage(rootId: string, hostName: string, { generation, page }: CatalogHead) {
  const previous = sessionsByHost()[rootId];
  const cached = previous?.snapshot;
  const sameRevision = cached && cached.catalog.revision === page.revision;
  if (
    sameRevision &&
    cached.generation === generation &&
    (previous?.kind === 'extending' || previous?.kind === 'ready')
  )
    return;
  // The push is a complete head, not a delta. No row or cursor in an older
  // suffix is guaranteed to survive a deletion, insertion or reorder.
  let snapshot: SessionSnapshot;
  try {
    snapshot = sameRevision
      ? { ...cached, generation }
      : sessionSnapshot(rootId, hostName, generation, catalogHead(page));
  } catch (cause) {
    setWindow(rootId, {
      kind: 'failed',
      snapshot: previous?.snapshot,
      extension:
        previous?.kind === 'extending' ||
        (previous?.kind === 'loadingHead' && previous.extend) ||
        Boolean(pendingRetry(previous)?.extension),
      error: errorMessage(cause),
    });
    return;
  }
  const retry = pendingRetry(previous);
  if (snapshot.catalog.after !== null) {
    if (previous?.kind === 'loadingHead' && previous.extend)
      return extendSessionWindow(rootId, hostName, snapshot);
    if (retry?.extension) {
      setWindow(rootId, { ...retry, snapshot });
      return;
    }
  }
  setWindow(rootId, { kind: 'ready', snapshot });
}

export function hostSessionSync(rootId: string) {
  const connection = activeHostInfo(rootId);
  if (!connection || !hasAgentEndpoint(connection)) return { kind: 'idle' } as const;
  const window = sessionsByHost()[rootId];
  const sub = activeSubscriptions.get(rootId);
  const watchError =
    sub?.connectionGeneration === connection.generation ? sub.catalogWatchError() : null;
  if (window?.kind === 'failed') return { kind: 'failed', error: window.error } as const;
  if (watchError || window?.kind === 'interrupted')
    return { kind: 'failed', error: watchError ?? undefined } as const;
  if (!window || window.kind === 'loadingHead') return { kind: 'syncing' } as const;
  return { kind: 'idle' } as const;
}

export const scopedSessionLoad = computed(() => {
  const windows = sessionsByHost();
  let hasItems = false;
  let loading = false;
  let refreshing = false;
  let failed = false;
  for (const { rootId } of scopedHosts()) {
    const snapshot = windows[rootId]?.snapshot;
    if (snapshot?.items.length) hasItems = true;
    const sync = hostSessionSync(rootId);
    if (sync.kind === 'failed') failed = true;
    if (sync.kind === 'syncing') {
      if (snapshot) refreshing = true;
      else loading = true;
    }
  }
  return { hasItems, loading, refreshing, failed };
});

function scopedWindows() {
  const scope = selectedScopeRootId();
  const byHost = sessionsByHost();
  return connectedHosts().flatMap(({ host, connection }) => {
    const window = byHost[host.rootId];
    return window && (scope === null || scope === host.rootId) && hasAgentEndpoint(connection)
      ? [{ host, window }]
      : [];
  });
}

const extendableSnapshot = (window: SessionWindow) =>
  window.kind === 'ready' && window.snapshot.catalog.after !== null ? window.snapshot : undefined;
export const canLoadMoreSessions = () =>
  scopedWindows().some(({ window }) => extendableSnapshot(window) !== undefined);
export const loadingMoreSessions = () =>
  scopedWindows().some(
    ({ window }) => window.kind === 'extending' || (window.kind === 'loadingHead' && window.extend),
  );
export const sessionPaginationFailed = () =>
  scopedWindows().some(({ window }) => window.kind === 'failed' || window.kind === 'interrupted');

export async function loadMoreSessions() {
  await Promise.all(
    scopedWindows().map(({ host: { rootId, hostName }, window }) => {
      const snapshot = extendableSnapshot(window);
      if (!snapshot) return;
      if (Object.hasOwn(pendingHeads(), rootId)) return publishPendingHead(rootId);
      return extendSessionWindow(rootId, hostName, snapshot);
    }),
  );
}

export function retryHostSessions(rootId: string) {
  const host = hostById(rootId);
  const sub = activeSubscriptions.get(rootId);
  if (!host || !sub) return;
  const window = sessionsByHost()[rootId];
  if (window?.kind === 'failed' || window?.kind === 'interrupted')
    void refreshHostSessions(rootId, host.hostName, 'retry');
  else sub.stopCatalog?.retry();
}

function holdsCatalog(rootId: string) {
  return browsingScope === 'all' || browsingScope === rootId;
}

// Catalog revisions are opaque digests. A live delivery wins over a
// background sample, even when its revision looks older.
const liveHeads = new Map<string, number>();

function receiveCatalogHead(rootId: string, hostName: string, head: CatalogHead) {
  liveHeads.set(rootId, (liveHeads.get(rootId) ?? 0) + 1);
  const window = sessionsByHost()[rootId];
  const revision = pendingHeads()[rootId]?.page.revision ?? window?.snapshot?.catalog.revision;
  if (revision !== undefined && revision !== head.page.revision) void refreshJoinedRooms(rootId);
  if (
    holdsCatalog(rootId) &&
    window?.snapshot &&
    !(window.kind === 'loadingHead' && window.explicit) &&
    window.snapshot.catalog.revision !== head.page.revision
  ) {
    // A browse spans transport generations. Keep the last complete head apart
    // from its displayed predecessor until the reader leaves that window.
    pendingHeads.update((previous) => ({ ...previous, [rootId]: head }));
    if (window.kind === 'extending' || window.kind === 'loadingHead') {
      const retry = window.kind === 'loadingHead' ? window.retry : undefined;
      setWindow(
        rootId,
        retry?.extension
          ? { ...retry, snapshot: window.snapshot }
          : { kind: 'ready', snapshot: window.snapshot },
      );
    }
    return;
  }
  dropPendingHead(rootId);
  return applySessionPage(rootId, hostName, head);
}

function reportCatalogDelivery(rootId: string, sub: SessionSubscription, outcome: 'ok' | 'failed') {
  const step = diagnosticTimers.firstCatalogDelivery(sub, outcome);
  if (step && activeHostInfo(rootId)?.generation === sub.connectionGeneration)
    recordStep({ root: rootId, ...step, generation: sub.connectionGeneration });
}

function watchSessionCatalog(rootId: string, hostName: string, sub: SessionSubscription) {
  diagnosticTimers.start(sub);
  sub.stopCatalog = watchHost<AgentSessionPage>(
    rootId,
    sub.connectionGeneration,
    'catalog:' + rootId + ':' + ++subSeq,
    'catalog',
    catalogInput('all'),
    (page) => {
      reportCatalogDelivery(rootId, sub, 'ok');
      if (showArchived()) return;
      const window = sessionsByHost()[rootId];
      if (sub.headRequest && window?.kind === 'loadingHead' && window.explicit) {
        // The stream may still be delivering a pre-mutation page. Only a
        // list dispatched after the edit can acknowledge the explicit read.
        if (
          page.revision !== window.snapshot?.catalog.revision &&
          page.revision !== pendingHeads()[rootId]?.page.revision
        )
          sub.headRequest.watchRevision = page.revision;
        return;
      }
      sub.headRequest = undefined;
      void receiveCatalogHead(rootId, hostName, { generation: sub.connectionGeneration, page });
    },
    (cause) => {
      reportCatalogDelivery(rootId, sub, 'failed');
      sub.catalogWatchError.set(errorMessage(cause));
    },
    () => sub.catalogWatchError.set(null),
  );
}

export async function refreshHostSessions(
  rootId: string,
  hostName: string,
  reason: 'background' | 'mutation' | 'retry' = 'background',
) {
  const sub = activeSubscriptions.get(rootId);
  if (!sub) return;
  const retry = reason === 'retry';
  if (retry) {
    sub.stopCatalog?.retry();
    sub.stopBakaWork.retry();
    void refreshJoinedRooms(rootId);
  }
  const request: NonNullable<SessionSubscription['headRequest']> = {};
  sub.headRequest = request;
  sub.bakaRequest = request;
  sub.bakaWorkRequest = request;
  const current = () =>
    activeSubscriptions.get(rootId) === sub &&
    activeHostInfo(rootId)?.generation === sub.connectionGeneration;
  const previous = sessionsByHost()[rootId];
  if (previous?.kind !== 'extending' || reason !== 'background') {
    const pending = pendingRetry(previous);
    setWindow(rootId, {
      kind: 'loadingHead',
      explicit: reason !== 'background' || (previous?.kind === 'loadingHead' && previous.explicit),
      snapshot: previous?.snapshot,
      retry: retry ? undefined : pending,
      extend:
        (previous?.kind === 'loadingHead' && previous.extend) ||
        (retry && Boolean(pending?.extension)),
    });
  }
  const filter = sessionFilter();
  await Promise.all([
    listSessionPage(rootId, filter)
      .then(async (page) => {
        if (!current() || sub.headRequest !== request) return;
        const watchRevision = request.watchRevision;
        sub.headRequest = undefined;
        const generation = sub.connectionGeneration;
        const applied = receiveCatalogHead(rootId, hostName, { generation, page });
        // Neither digest orders the two replies. Sample once after both if
        // they disagree; a subsequent stream delivery supersedes this sample.
        if (watchRevision !== undefined && watchRevision !== page.revision && !applied) {
          sub.headRequest = request;
          const latest = await listSessionPage(rootId, filter);
          if (current() && sub.headRequest === request) {
            sub.headRequest = undefined;
            return receiveCatalogHead(rootId, hostName, { generation, page: latest });
          }
        }
        return applied;
      })
      .catch((cause) => {
        if (!current() || sub.headRequest !== request) return;
        const window = sessionsByHost()[rootId];
        if (window?.kind === 'loadingHead') {
          setWindow(rootId, {
            kind: 'failed',
            snapshot: window.snapshot,
            extension: window.retry?.extension ?? window.extend,
            error: errorMessage(cause),
          });
        } else {
          console.warn('Could not refresh sessions', cause);
        }
      }),
    hostQuery<BakaOutbox>('agent', 'bakaOutbox', { limit: 0 }, rootId)
      .then((outbox) => {
        if (current() && sub.bakaRequest === request) {
          rememberHostBakaSession(rootId, outbox.sessionId);
          rememberHostBakaSession(rootId, outbox.activeSessionId);
          bakasByHost.update((prev) => ({
            ...prev,
            [rootId]: bakaHead(prev[rootId], outbox, sub.connectionGeneration),
          }));
        }
      })
      .catch((cause) => {
        if (current()) console.warn('Baka outbox unavailable', cause);
      }),
    hostQuery<BakaWorkItemsSnapshot>('agent', 'bakaWorkItems', {}, rootId)
      .then((snapshot) => {
        if (current() && sub.bakaWorkRequest === request) {
          recordBakaWorkSnapshot(rootId, sub.connectionGeneration, snapshot, 'query');
        }
      })
      .catch((cause) => {
        if (current()) {
          if (sub.bakaWorkRequest === request) {
            recordBakaWorkError(rootId, sub.connectionGeneration, cause, 'query');
          }
          console.warn('Baka work items unavailable', cause);
        }
      }),
  ]);
}

export async function refreshAllSessions(
  reason: 'background' | 'mutation' | 'retry' = 'background',
  rootId?: string | null,
) {
  if (reason === 'retry') retryDisconnectedHosts(rootId);
  const hosts = connectedHosts().filter(
    (entry) => hasAgentEndpoint(entry.connection) && (!rootId || entry.host.rootId === rootId),
  );
  await Promise.all(
    hosts.map((entry) => refreshHostSessions(entry.host.rootId, entry.host.hostName, reason)),
  );
}

export async function changeSessionArchive(
  { rootId, hostName, session }: ScopedSession,
  generation: number | undefined,
) {
  if (generation == null) {
    showToast(tr('Computer is offline'));
    return;
  }
  const pending = pendingHeads()[rootId]?.page.sessions.find((s) => s.id === session.id);
  if (pending && session.revision !== pending.revision) {
    showToast(tr('Refresh and try again.'));
    await refreshHostSessions(rootId, hostName, 'mutation');
    return;
  }

  try {
    const result = await submitSessionChange(rootId, generation, {
      sessionId: session.id,
      expectedRevision: session.revision,
      action: session.archived ? 'restore' : 'archive',
    });
    if (result.kind === 'changed') {
      if (activeHostInfo(rootId)?.generation === generation) hapticNotification('success');
    } else {
      if (activeHostInfo(rootId)?.generation === generation) hapticNotification('error');
      showToast(
        result.kind === 'revision_conflict'
          ? tr('Refresh and try again.')
          : tr('Could not update the conversation.'),
      );
      if (result.kind === 'rejected' && result.reason !== 'session_unavailable') return;
    }
  } catch (cause) {
    if (activeHostInfo(rootId)?.generation === generation) hapticNotification('error');
    showToast(cause instanceof Error ? cause.message : String(cause));
    if (cause instanceof MutationNotSubmitted) return;
  }
  await refreshHostSessions(rootId, hostName, 'mutation');
}

export function togglePinSession(item: ScopedSession) {
  return updatePlacement(item, { pinned: !item.session.pinned });
}

export function moveToConversations(item: ScopedSession) {
  return updatePlacement(item, { pinned: item.session.pinned, moveToConversations: true });
}

async function updatePlacement(
  item: ScopedSession,
  placement: Pick<ServiceMethods['agent']['metadata']['input'], 'pinned' | 'moveToConversations'>,
): Promise<boolean> {
  const { rootId } = item;
  const generation = activeHostInfo(rootId)?.generation;
  try {
    const res = await hostMutate<{ kind: string; reason?: unknown }>(
      'agent',
      'metadata',
      {
        sessionId: item.session.id,
        expectedRevision: item.session.revision,
        title: item.session.title,
        labels: item.session.labels ?? [],
        ...placement,
      },
      { rootId, generation },
    );
    if (res.kind === 'revision_conflict') {
      await refreshHostSessions(item.rootId, item.hostName, 'mutation');
      throw new Error(tr('Refresh and try again.'));
    }
    if (res.kind === 'rejected')
      throw new Error(tr('Could not update the conversation.'), { cause: res.reason });
    if (activeHostInfo(rootId)?.generation === generation) hapticSelection();
    await refreshHostSessions(item.rootId, item.hostName, 'mutation');
    return true;
  } catch (cause) {
    if (activeHostInfo(rootId)?.generation === generation) hapticNotification('error');
    showToast(cause instanceof Error ? cause.message : String(cause));
    return false;
  }
}

export async function renameSession(item: ScopedSession, nextTitle: string): Promise<boolean> {
  const trimmed = nextTitle.trim();
  if (!trimmed) return false;
  const { rootId } = item;
  const generation = activeHostInfo(rootId)?.generation;
  try {
    const res = await hostMutate<{ kind: string; reason?: unknown }>(
      'agent',
      'metadata',
      {
        sessionId: item.session.id,
        expectedRevision: item.session.revision,
        title: trimmed,
        labels: item.session.labels ?? [],
        pinned: item.session.pinned,
      },
      { rootId, generation },
    );
    if (res.kind === 'revision_conflict') {
      await refreshHostSessions(item.rootId, item.hostName, 'mutation');
      throw new Error(tr('Refresh and try again.'));
    }
    if (res.kind === 'rejected')
      throw new Error(tr('Could not update the conversation.'), { cause: res.reason });
    if (activeHostInfo(rootId)?.generation === generation && trimmed !== item.session.title)
      hapticNotification('success');
    await refreshHostSessions(item.rootId, item.hostName, 'mutation');
    return true;
  } catch (cause) {
    if (activeHostInfo(rootId)?.generation === generation) hapticNotification('error');
    showToast(cause instanceof Error ? cause.message : String(cause));
    return false;
  }
}

type SessionChange = ServiceMethods['agent']['changeSession'];

function submitSessionChange(rootId: string, generation: number, input: SessionChange['input']) {
  return hostMutate<SessionChange['output']>(
    'agent',
    'changeSession',
    { ...input },
    { rootId, generation },
  );
}

function changeRejection(
  reason: Extract<SessionChange['output'], { kind: 'rejected' }>['reason'],
  deleting: boolean,
) {
  switch (reason) {
    case 'busy':
      return tr('This conversation is busy. Check pending requests and queued messages.');
    case 'closed':
      return tr('Maka is shutting down. Try again after it restarts.');
    case 'session_unavailable':
      return tr('This conversation is no longer available.');
    case 'workspace_unavailable':
      return tr('The project directory is unavailable.');
    default:
      return deleting
        ? tr('The computer rejected deletion: {reason}', { reason })
        : tr('Could not update the conversation.') + ' (' + reason + ')';
  }
}

export async function deleteSession(
  item: ScopedSession,
  confirm: (title: string, computer: string, generation: number) => Promise<RemovalChoice>,
) {
  const { rootId, hostName } = item;
  const generation = activeHostInfo(rootId)?.generation;
  if (generation == null) {
    showToast(tr('Computer is offline'));
    return;
  }
  const { id, title, revision } =
    pendingHeads()[rootId]?.page.sessions.find((s) => s.id === item.session.id) ?? item.session;
  const remove = await confirm(title, hostName, generation);
  if (!remove) return;

  let res: SessionChange['output'] | undefined;
  try {
    res = await submitSessionChange(rootId, generation, {
      sessionId: id,
      expectedRevision: revision,
      ...remove(item.key),
    });
  } catch (cause) {
    if (cause instanceof MutationNotSubmitted) {
      if (activeHostInfo(rootId)?.generation === generation) hapticNotification('error');
      showToast(cause.message);
      return;
    }
    console.warn('Could not confirm conversation deletion', cause);
  }
  if (activeHostInfo(rootId)?.generation === generation)
    hapticNotification(res?.kind === 'removed' ? 'warning' : 'error');
  if (res?.kind === 'rejected') {
    showToast(changeRejection(res.reason, true));
    if (res.reason !== 'session_unavailable') return;
  } else if (res?.kind === 'revision_conflict') {
    showToast(tr('The conversation changed. Review it before deleting.'));
  } else if (res?.kind !== 'removed') {
    showToast(tr('Deletion not confirmed. Refresh the conversation list to check.'));
  }
  await refreshHostSessions(rootId, hostName, 'mutation');
}

type WorkspaceChange = ServiceMethods['agent']['changeSessionWorkspace'];

export async function editCatalogSession(
  {
    rootId,
    generation,
    session,
  }: {
    rootId: string;
    generation: number;
    session: Pick<AgentSession, 'id' | 'revision' | 'kind'> & { workspace: { path: string } };
  },
  change: Omit<SessionChange['input'], 'sessionId' | 'expectedRevision'> | { path: string },
): Promise<'changed' | 'unchanged'> {
  const sessionId = session.id;
  const expectedRevision = session.revision;
  // The catalog can arrive before the Baka outbox. Archiving a Baka also archives its descendants.
  if (session.kind === 'agent') {
    const head = await hostQuery<BakaOutbox>(
      'agent',
      'bakaOutbox',
      { sessionId, limit: 0 },
      rootId,
      generation,
    );
    if (head.sessionId === sessionId) throw new Error(tr('Baka can’t be edited in bulk.'));
  }
  // The visible catalog can be frozen while scrolling. Confirm a no-op without writing.
  if ('path' in change && session.workspace.path === change.path) {
    const { session: live } = await hostQuery<{ session: AgentSession }>(
      'agent',
      'observe',
      { sessionId },
      rootId,
      generation,
    );
    if (live.revision !== expectedRevision || live.workspace.path !== change.path)
      throw new Error(tr('Refresh and try again.'));
    return 'unchanged';
  }
  const action = 'action' in change ? change.action : undefined;
  const deleting = action === 'remove' || action === 'remove_keep_members';
  let result: SessionChange['output'] | WorkspaceChange['output'];
  try {
    if ('action' in change) {
      const lifecycle = await submitSessionChange(rootId, generation, {
        sessionId,
        expectedRevision,
        ...change,
      });
      if (lifecycle.kind === 'removed' && deleting && lifecycle.sessionId === sessionId)
        return 'changed';
      if (
        lifecycle.kind === 'changed' &&
        !deleting &&
        lifecycle.session.id === sessionId &&
        lifecycle.session.archived === (action === 'archive')
      )
        return 'changed';
      result = lifecycle;
    } else {
      result = await hostMutate<WorkspaceChange['output']>(
        'agent',
        'changeSessionWorkspace',
        { sessionId, expectedRevision, path: change.path } satisfies WorkspaceChange['input'],
        { rootId, generation },
      );
      if (result.kind === 'changed') return 'changed';
    }
  } catch (cause) {
    if (cause instanceof MutationNotSubmitted) throw cause;
    throw new Error(
      tr('Could not confirm the result of “{action}”.', {
        action: deleting
          ? tr('Delete')
          : action === 'archive'
            ? tr('Archive')
            : action === 'restore'
              ? tr('Restore')
              : tr('Move to Project'),
      }) +
        ' ' +
        errorMessage(cause),
      { cause },
    );
  }
  if (result.kind === 'rejected')
    throw new Error(changeRejection(result.reason, deleting), { cause: result });
  if (result.kind === 'revision_conflict')
    throw new Error(tr('Refresh and try again.'), { cause: result });
  throw new Error(tr('Could not update the conversation.'), { cause: result });
}

export async function listHostProjects(rootId: string, current: () => boolean) {
  type Page = ServiceMethods['agent']['projects']['output'];
  const projects: (AgentProject & { path: string })[] = [];
  let cursor: Extract<Page, { kind: 'projects' }>['next'] = null;
  do {
    const page: Page = await hostQuery<Page>('agent', 'projects', { kind: 'list', cursor }, rootId);
    if (!current()) return [];
    if (page.kind !== 'projects')
      throw new Error(tr('Projects are unavailable.'), { cause: page.kind });
    for (const project of page.projects) {
      if (!project.archived && project.available !== false && project.path != null)
        projects.push({ ...project, path: project.path });
    }
    cursor = page.next;
  } while (cursor != null);
  return projects;
}

export async function listHostModels(rootId: string, current: () => boolean) {
  type Page = ServiceMethods['agent']['models']['output'];
  for (let attempt = 0; attempt < 3; attempt += 1) {
    let input: ServiceMethods['agent']['models']['input'] = { kind: 'start', query: '' };
    const choices: Extract<Page, { kind: 'ready' }>['choices'] = [];
    let changed = false;
    for (;;) {
      const page: Page = await hostQuery<Page>('agent', 'models', input, rootId);
      if (!current()) return [];
      if (page.kind === 'changed') {
        changed = true;
        break;
      }
      choices.push(...page.choices);
      if (page.next == null) return choices;
      input = { kind: 'continue', revision: page.revision, cursor: page.next };
    }
    if (!changed) break;
  }
  throw new Error(tr('Could not load models.'));
}

export async function listHostDirectoryRoots(
  rootId: string,
): Promise<{ name: string; path: string }[]> {
  const page = await hostQuery<ServiceMethods['agent']['directories']['output']>(
    'agent',
    'directories',
    { kind: 'roots' },
    rootId,
  );
  if (page.kind !== 'roots') throw new Error(tr('Unavailable'), { cause: page.kind });
  return page.roots;
}

type JoinedRooms = ServiceMethods['agent']['joinedRooms']['output'];
export type JoinedRoom = { rootId: string } & Pick<
  JoinedRooms['rooms'][number],
  'sessionId' | 'membershipId' | 'title' | 'hostName' | 'mode' | 'localSessionId'
>;
const joinedByHost = signal<
  Record<string, { generation: number; computer: RoomComputer } & (JoinedRooms | { error: string })>
>({});

export const scopedJoinedRooms = computed(() =>
  scopedHosts().flatMap(({ rootId, hostName }) => {
    const group = joinedByHost()[rootId];
    const connection = activeHostInfo(rootId);
    return group &&
      connection?.generation === group.generation &&
      group.computer.matches(hostById(rootId), connection.generation)
      ? [{ rootId, hostName, ...group }]
      : [];
  }),
);

export function joinedRoomForMember(rootId: string, membershipId: string) {
  const group = joinedByHost()[rootId];
  if (!group || !('rooms' in group) || activeHostInfo(rootId)?.generation !== group.generation)
    return;
  const room = group.rooms.find((r) => r.membershipId === membershipId);
  if (room) return { room: { rootId, ...room }, computer: group.computer };
}

export async function refreshJoinedRooms(rootId: string) {
  const sub = activeSubscriptions.get(rootId);
  if (!sub) return;
  const computer = roomComputer(hostById(rootId), sub.connectionGeneration);
  if (!computer || !computer.matches(hostById(rootId), activeHostInfo(rootId)?.generation)) return;
  const request = hostQuery<JoinedRooms>(
    'agent',
    'joinedRooms',
    {},
    rootId,
    sub.connectionGeneration,
  );
  const current = { computer };
  sub.roomsRequest = current;
  const group = await request.catch((cause) => ({ error: errorMessage(cause) }));
  if (
    activeSubscriptions.get(rootId) === sub &&
    sub.roomsRequest === current &&
    computer.matches(hostById(rootId), activeHostInfo(rootId)?.generation)
  )
    joinedByHost.update((previous) => ({
      ...previous,
      [rootId]: { generation: sub.connectionGeneration, computer, ...group },
    }));
}

export type RoomState = ServiceMethods['agent']['roomState']['output'];
export type RoomMember = RoomState['members'][number];
export type RoomAction = ServiceMethods['agent']['roomManage']['input']['action'];

export function previewGeneration({ rootId, session }: ScopedSession) {
  const host = activeHostInfo(rootId);
  const generation = previewHostGeneration(
    session.incognito,
    host && hasAgentEndpoint(host) ? host.generation : undefined,
  );
  if (generation === undefined) return;
  return previewCatalogGeneration(generation, sessionsByHost()[rootId]?.snapshot?.generation);
}

export function readPreview(item: ScopedSession, generation: number) {
  return hostQuery<AgentHistoryPage>(
    'agent',
    'history',
    {
      sessionId: item.session.id,
      position: { kind: 'tail' },
      includeThinking: false,
      view: 'chat',
    },
    item.rootId,
    generation,
  );
}

export function readRoom(rootId: string, sessionId: string) {
  return hostQuery<RoomState>('agent', 'roomState', { sessionId }, rootId);
}

export function manageRoom(
  rootId: string,
  generation: number,
  sessionId: string,
  action: RoomAction,
) {
  return hostMutate<ServiceMethods['agent']['roomManage']['output']>(
    'agent',
    'roomManage',
    { sessionId, action },
    { rootId, generation },
  );
}

export type RoomMemberAttempt = {
  role: ServiceMethods['agent']['roles']['output']['roles'][number];
  operationId: string;
  sessionId?: string;
};

export async function spawnRoomMember(
  room: ScopedSession,
  generation: number,
  attempt: RoomMemberAttempt,
) {
  if (attempt.sessionId) return attempt.sessionId;
  const { role, operationId } = attempt;
  const path = room.session.workspace?.path;
  try {
    const created = await createHostSession({
      homeRoom: { kind: 'local', roomSessionId: room.session.id },
      rootId: room.rootId,
      generation,
      operationId,
      kind: 'agent',
      title: role.name,
      automaticTitle: false,
      role: role.slug,
      roleLocation: role.location,
      workspace:
        role.workspace === 'worktree' && path
          ? { kind: 'isolated_git', path }
          : { kind: 'session', sessionId: room.session.id },
    });
    attempt.sessionId = created.session.id;
    return attempt.sessionId;
  } catch (cause) {
    // A rejection is journaled. Only an uncertain outcome must replay the same operation.
    if (cause instanceof MutationRejected) attempt.operationId = crypto.randomUUID();
    throw cause;
  }
}

export function listHostFiles(
  rootId: string,
  input: ServiceMethods['agent']['listFiles']['input'],
) {
  return hostQuery<ServiceMethods['agent']['listFiles']['output']>(
    'agent',
    'listFiles',
    { ...input },
    rootId,
  );
}

export async function createHostSession(params: {
  rootId: string;
  generation: number;
  operationId?: string;
  title: string;
  kind: 'agent' | 'room';
  workspace: AgentWorkspaceSelection;
  automaticTitle: boolean;
  bakaWorkMode?: ServiceMethods['agent']['create']['input']['bakaWorkMode'];
  role?: string | null;
  homeRoom?: ServiceMethods['agent']['create']['input']['homeRoom'];
  guestAgent?: boolean;
  roleLocation?: ServiceMethods['agent']['create']['input']['roleLocation'];
  backend?: AgentBackendPreference | null;
}): Promise<ScopedSession> {
  const res = await hostMutate<ServiceMethods['agent']['create']['output']>(
    'agent',
    'create',
    {
      incognito: false,
      kind: params.kind,
      ...(params.homeRoom && { homeRoom: params.homeRoom }),
      ...(params.guestAgent && { guestAgent: true }),
      role: params.role ?? null,
      roleLocation: params.roleLocation ?? null,
      backend: params.kind === 'room' ? null : (params.backend ?? null),
      automaticTitle: params.kind === 'room' ? false : params.automaticTitle,
      ...(params.bakaWorkMode && { bakaWorkMode: params.bakaWorkMode }),
      tools: null,
      title: params.title,
      labels: [],
      workspace: params.workspace,
    },
    { rootId: params.rootId, generation: params.generation, operationId: params.operationId },
  );
  if (res.kind === 'rejected')
    throw new MutationRejected(tr('Could not open the conversation.'), { cause: res.reason });
  const session = res.session;
  const hostName = hostById(params.rootId)?.hostName ?? params.rootId;
  await refreshHostSessions(params.rootId, hostName, 'mutation');
  return {
    key: params.rootId + '::' + session.id,
    rootId: params.rootId,
    hostName,
    session,
  };
}

function pruneForgottenHosts<T>(
  cache: { update: (update: (previous: Record<string, T>) => Record<string, T>) => void },
  saved: Set<string>,
) {
  cache.update((previous) => {
    const removed = Object.keys(previous).filter((rootId) => !saved.has(rootId));
    if (removed.length === 0) return previous;
    const next = { ...previous };
    for (const rootId of removed) delete next[rootId];
    return next;
  });
}

export function startSessionsStore() {
  if (initialized) return;
  initialized = true;

  let baseline = new Map(liveHeads);
  let activation = 0;
  effect(() => {
    const current = ++activation;
    const phase = lifecycle();
    if (phase === 'background') baseline = new Map(liveHeads);
    if (phase !== 'active' || !isBootstrapped()) return;
    void takeSessionHead()
      .then((heads) => {
        if (current !== activation || showArchived()) return;
        for (const { rootId, peerId, generation, page } of heads) {
          if ((baseline.get(rootId) ?? 0) !== (liveHeads.get(rootId) ?? 0)) continue;
          const host = hostById(rootId);
          if (!host || host.peerId !== peerId || host.ephemeral || host.mirrored) continue;
          if ((activeHostInfo(rootId)?.generation ?? null) !== generation) continue;
          const window = sessionsByHost()[rootId];
          if (window?.kind === 'extending') continue;
          if (window?.kind === 'loadingHead') {
            if (window.explicit || window.snapshot) continue;
            try {
              setWindow(rootId, {
                ...window,
                snapshot: sessionSnapshot(
                  rootId,
                  host.hostName,
                  generation ?? 0,
                  catalogHead(page),
                ),
              });
            } catch (cause) {
              console.warn('Invalid refreshed session head', cause);
            }
          } else {
            receiveCatalogHead(rootId, host.hostName, { generation: generation ?? 0, page });
          }
        }
      })
      .catch((cause) => console.warn('Could not read refreshed session heads', cause));
  });

  onWatchAvailability((available) => {
    for (const sub of activeSubscriptions.values()) {
      sub.stopCatalog?.setAvailable(available);
      sub.stopBaka.setAvailable(available);
      sub.stopBakaWork.setAvailable(available);
    }
  });

  effect(() => {
    const current = connectedHosts().filter(({ connection }) => hasAgentEndpoint(connection));
    const roots = new Map(
      current.map(({ host, connection }) => [host.rootId, connection.generation]),
    );
    for (const [rootId, sub] of activeSubscriptions) {
      if (roots.has(rootId) && roots.get(rootId) === sub.connectionGeneration) continue;
      activeSubscriptions.delete(rootId);
      sub.stopCatalog?.();
      sub.stopBaka();
      sub.stopBakaWork();
      const window = untracked(() => sessionsByHost()[rootId]);
      if (window?.kind === 'extending' || window?.kind === 'loadingHead') {
        setWindow(rootId, {
          ...(window.kind === 'loadingHead' && window.retry
            ? window.retry
            : { kind: 'interrupted', extension: window.kind === 'extending' || window.extend }),
          snapshot: window.snapshot,
        });
      }
    }
    // Keep the last catalog visible across transport loss; only unpairing forgets it.
    const saved = new Set(savedHosts().map(({ rootId }) => rootId));
    pruneForgottenHosts(pendingHeads, saved);
    pruneForgottenHosts(sessionsByHost, saved);
    pruneForgottenHosts(bakasByHost, saved);
    pruneForgottenHosts(bakaWorkItemsByHost, saved);
    pruneForgottenHosts(knownBakaSessionsByHost, saved);
    pruneForgottenHosts(joinedByHost, saved);
    for (const {
      host,
      connection: { generation },
    } of current) {
      const { rootId, hostName } = host;
      const existing = activeSubscriptions.get(rootId);
      if (existing) {
        if (!existing.roomsRequest?.computer.matches(host, generation))
          untracked(() => void refreshJoinedRooms(rootId));
        continue;
      }
      const sub: SessionSubscription = {
        connectionGeneration: generation,
        catalogWatchError: signal<string | null>(null),
        stopBaka: watchHost<BakaOutbox>(
          rootId,
          generation,
          'baka:' + rootId + ':' + ++subSeq,
          'watchBakaOutbox',
          { limit: 0 },
          (outbox) => {
            sub.bakaRequest = undefined;
            rememberHostBakaSession(rootId, outbox.sessionId);
            rememberHostBakaSession(rootId, outbox.activeSessionId);
            bakasByHost.update((prev) => ({
              ...prev,
              [rootId]: bakaHead(prev[rootId], outbox, generation),
            }));
          },
          (cause) => console.warn('Could not watch Baka outbox', cause),
        ),
        stopBakaWork: watchHost<BakaWorkItemsSnapshot>(
          rootId,
          generation,
          'bakaWork:' + rootId + ':' + ++subSeq,
          'watchBakaWorkItems',
          {},
          (snapshot) => {
            sub.bakaWorkRequest = undefined;
            recordBakaWorkSnapshot(rootId, generation, snapshot, 'watch');
          },
          (cause) => {
            recordBakaWorkError(rootId, generation, cause, 'watch');
            console.warn('Could not watch Baka work items', cause);
          },
        ),
      };
      activeSubscriptions.set(rootId, sub);
      watchSessionCatalog(rootId, hostName, sub);
      untracked(() => {
        void refreshHostSessions(rootId, hostName);
        void refreshJoinedRooms(rootId);
      });
    }
  });
}
