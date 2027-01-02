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

import { TerminalGrid } from 'maka/host';
import { cleanup, computed, effect, platform, signal, untracked, type Signal } from 'nsh';
import type {
  ClientOperation,
  OperationReply,
  RawAction,
  ResourceUpdate,
  TerminalControlReceipt,
  TerminalPage,
  TerminalSize,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { Host, ScopedHost } from './host';
import { abandonTerminal, pendingTerminals, recoverTerminal, terminalMutation } from './host';
import { tr } from './locale';
import {
  isCurrentTerminalInventory,
  isPersonalTerminalForScope,
  pruneTerminalInventories,
  terminalInventoryKey,
} from './stage/launchpadCore';
import { createPendingRecovery } from './pendingRecovery';
import { controlQueue } from './terminalInput';
import {
  collectRefs,
  containsRef,
  findNeighbor,
  reconcileShellTabs,
  setSplitRatio,
  type NavDirection,
  type PendingPlacement,
  type ShellTab,
  type SplitDirection,
} from './terminalLayout';
import { ActionPending, errorText, isObservationCancelled, renderText, UiError } from './text';

type Stream<T> = { next(): Promise<T | null>; close(): Promise<void> };
type Watch<T> = { closed: boolean; stream: Stream<T> | null };
type TerminalRow = { value: Signal<ResourceUpdate> };
type TerminalTarget = { sessionId: string; ref: string; humanOnly?: boolean };
export type TerminalAttention = 'success' | 'danger' | 'accent';

type GridApplyResult = {
  after: number;
  status: string;
  title?: string;
  cwd?: string;
  commandRunning?: boolean;
  lastExitCode?: number | null;
  commandDoneSeq?: number;
  bellSeq?: number;
};

export function terminalStatus(status: ResourceUpdate['result']['status']): string {
  switch (status) {
    case 'starting':
      return tr('starting');
    case 'running':
      return tr('running');
    case 'completed':
      return tr('completed');
    case 'failed':
      return tr('failed');
    case 'timed_out':
      return tr('timed_out');
    case 'cancelled':
      return tr('cancelled');
    case 'orphaned':
      return tr('orphaned');
  }
}

export function completed<T>(
  outcome: { kind: 'completed'; value: T } | { kind: 'failed'; message: string },
): T {
  if (outcome.kind === 'failed') throw new Error(outcome.message);
  return outcome.value;
}

export const terminalRunning = (entry: ResourceUpdate) =>
  entry.result.status === 'starting' || entry.result.status === 'running';

function confirmedExit(target: TerminalTarget, original: ResourceUpdate, resource: ResourceUpdate) {
  if (
    resource.sessionId !== target.sessionId ||
    resource.result.ref !== target.ref ||
    resource.initiator !== original.initiator ||
    resource.result.mode !== original.result.mode ||
    resource.ownership.kind !== 'local' ||
    terminalRunning(resource)
  )
    throw new UiError('Invalid terminal receipt.');
  if (resource.result.status === 'orphaned')
    throw new UiError('The original terminal result is still unknown. It was not repeated.');
  return resource;
}

const closeError = (reason: unknown) => {
  if (!isObservationCancelled(reason))
    console.warn('Could not close terminal observation:', reason);
};

const stop = (watch: Watch<unknown> | null) => {
  if (!watch) return;
  watch.closed = true;
  const stream = watch.stream;
  watch.stream = null;
  if (stream) void stream.close().catch(closeError);
};

const nativeTerminal = platform.os !== 'web';
const DEFAULT_SIZE = { cols: 80, rows: 24 };
const DEFAULT_FONT_SIZE = 13;
const MIN_FONT_SIZE = 9;
const MAX_FONT_SIZE = 28;

export function createTerminals(
  host: Host,
  options: {
    sessionId(): string | null;
    sessions(): readonly string[];
    active(): 'terminals' | 'agent-terminals' | null;
    keepAlive?(): boolean;
    humanOnly?(): boolean;
    empty(sessionId: string): void;
    report(reason: unknown): void;
  },
) {
  const personalKeptAlive = () =>
    options.active() === 'terminals' || Boolean(options.keepAlive?.());
  const observe = () => options.active() !== null || Boolean(options.keepAlive?.());

  let initialSize: TerminalSize = DEFAULT_SIZE;
  const setInitialSize = (size: TerminalSize) => {
    if (size.cols >= 2 && size.rows >= 1) initialSize = size;
  };

  const fontSize = signal(DEFAULT_FONT_SIZE);
  const optionAsAlt = signal(platform.os === 'macos');
  const attention = signal<TerminalAttention | null>(null);
  const clearAttention = () => attention.set(null);

  const zoomIn = () => fontSize.set(Math.min(MAX_FONT_SIZE, fontSize() + 1));
  const zoomOut = () => fontSize.set(Math.max(MIN_FONT_SIZE, fontSize() - 1));
  const resetZoom = () => fontSize.set(DEFAULT_FONT_SIZE);

  const entries = signal<TerminalRow[]>([]);
  const error = signal<unknown>('');
  const listState = signal<'idle' | 'loading' | 'ready'>('idle');
  const loading = () => listState() === 'loading';
  const starting = signal(false);
  const wantShell = signal(false);
  const pending = signal<ClientOperation[]>([]);
  const recovering = signal(false);
  const known = signal(false);
  const models = new Map<string, TerminalModel>();
  const modelVersion = signal(0);
  const isHumanOnly = () => Boolean(options.humanOnly?.());
  let scope: ScopedHost | null = null;
  let scopeHumanOnly = false;
  let alive = true;
  let tabSeq = 0;
  const nextLayoutId = () => `term-${++tabSeq}`;

  type ListWatch = Watch<unknown> & { dismissed: Set<string> };
  let watch: ListWatch | null = null;
  const owns = (session: string) =>
    alive &&
    options.sessionId() === session &&
    scope?.sessionId === session &&
    isHumanOnly() === scopeHumanOnly;

  const refreshPending = async (session: string, owner: ScopedHost) => {
    const originals = await pendingTerminals(owner);
    if (owns(session) && scope === owner) {
      pending.set(originals);
      known.set(true);
    }
  };

  const mutate = async <M extends 'start' | 'stop' | 'release'>(
    owner: ScopedHost,
    method: M,
    input: Parameters<typeof terminalMutation<M>>[2],
  ): ReturnType<typeof terminalMutation<M>> => {
    if (method !== 'release') {
      if (scope !== owner || !owns(owner.sessionId)) {
        if (method !== 'stop' || (await pendingTerminals(owner)).length) throw new ActionPending();
      } else if (!known() || pending().length) throw new ActionPending();
    }
    try {
      return await terminalMutation(owner, method, input);
    } catch (reason) {
      if (owns(owner.sessionId) && scope === owner) {
        try {
          await refreshPending(owner.sessionId, owner);
        } catch (failure) {
          if (owns(owner.sessionId) && scope === owner) {
            known.set(false);
            error.set(failure);
          }
        }
      }
      throw reason;
    }
  };

  type Shell = TerminalRow & { number: number };
  type Inventory = {
    sessionId: string;
    next: number;
    selected: string | null;
    numbers: Map<string, number>;
    closing: Map<string, Promise<boolean>>;
    all: boolean;
    launch: Promise<void> | null;
    tabs: ShellTab[];
    activeTabId: string | null;
    autoClosed: Set<string>;
    pendingPlacement: PendingPlacement | null;
  };

  const inventories = new Map<string, Inventory>();
  const inventory = (session: string, humanOnly = scopeHumanOnly) => {
    const key = terminalInventoryKey(session, humanOnly);
    let value = inventories.get(key);
    if (!value) {
      value = {
        sessionId: session,
        next: 1,
        selected: null,
        numbers: new Map(),
        closing: new Map(),
        all: false,
        launch: null,
        tabs: [],
        activeTabId: null,
        autoClosed: new Set(),
        pendingPlacement: null,
      };
      inventories.set(key, value);
    }
    return value;
  };

  type PendingCloseConfirm =
    | { kind: 'pane'; sessionId: string; ref: string }
    | { kind: 'tab'; sessionId: string; tabId: string }
    | { kind: 'all'; sessionId: string };
  const pendingCloseConfirm = signal<PendingCloseConfirm | null>(null);

  const shells = signal<Shell[]>([]);
  const shellTabs = signal<ShellTab[]>([]);
  const activeTabId = signal<string | null>(null);
  const selectedShellRef = signal<string | null>(null);
  const agent = signal<TerminalModel | null>(null);
  const selected = signal<TerminalModel | null>(null);
  const closing = signal<ReadonlySet<string>>(new Set());
  const closingAll = signal(false);

  const activeTab = computed(() => {
    const id = activeTabId();
    const list = shellTabs();
    return list.find((t) => t.id === id) ?? list[0] ?? null;
  });

  const activePaneRef = computed(() => activeTab()?.activeRef ?? selectedShellRef());

  const changed = (list: Inventory) => {
    if (
      alive &&
      scope &&
      isCurrentTerminalInventory(inventories, scope.sessionId, scopeHumanOnly, list)
    ) {
      closing.set(new Set(list.closing.keys()));
      closingAll.set(list.all);
      starting.set(Boolean(list.launch));
    }
  };

  effect(() => {
    const ids = new Set(options.sessions());
    pruneTerminalInventories(inventories, ids);
  });

  effect(() => {
    if (options.active() === 'terminals') {
      untracked(() => attention.set(null));
    }
  });

  const personal = (entry: ResourceUpdate, humanOnly = scopeHumanOnly) =>
    isPersonalTerminalForScope(entry, humanOnly);

  const syncTabs = (
    list: Inventory,
    liveRefs: readonly string[],
    placement?: { ref: string; target: PendingPlacement } | null,
  ) => {
    let resolvedPlacement = placement ?? null;
    let effectiveRefs = liveRefs;
    if (!resolvedPlacement && list.pendingPlacement) {
      if (list.pendingPlacement.kind === 'replace') {
        // Hold newly arrived refs out of the layout until startWith confirms a running replacement;
        // otherwise a watchList `starting` frame followed by a `failed` receipt would drop the old pane.
        effectiveRefs = liveRefs.filter((ref) => list.tabs.some((t) => containsRef(t.root, ref)));
      } else {
        const arrived = liveRefs.find((ref) => !list.tabs.some((t) => containsRef(t.root, ref)));
        if (arrived) {
          resolvedPlacement = { ref: arrived, target: list.pendingPlacement };
          list.pendingPlacement = null;
        }
      }
    } else if (resolvedPlacement) {
      list.pendingPlacement = null;
    }
    const reconciled = reconcileShellTabs(
      list.tabs,
      effectiveRefs,
      nextLayoutId,
      resolvedPlacement,
    );
    list.tabs = reconciled;
    if (resolvedPlacement && resolvedPlacement.target.kind === 'tab') {
      const created = reconciled.find((t) => containsRef(t.root, resolvedPlacement.ref));
      if (created) list.activeTabId = created.id;
    } else if (resolvedPlacement && resolvedPlacement.target.kind === 'split') {
      const hostTab = reconciled.find((t) => containsRef(t.root, resolvedPlacement.ref));
      if (hostTab) list.activeTabId = hostTab.id;
    }
    if (!list.activeTabId || !reconciled.some((t) => t.id === list.activeTabId)) {
      list.activeTabId = reconciled.at(-1)?.id ?? null;
    }
    const curTab = reconciled.find((t) => t.id === list.activeTabId) ?? null;
    list.selected = curTab?.activeRef ?? null;
    shellTabs.set(reconciled);
    activeTabId.set(list.activeTabId);
    selectedShellRef.set(list.selected);
  };

  const choose = (ref: string | null) => {
    if (!scope) return;
    const list = inventory(scope.sessionId);
    list.selected = ref;
    if (ref) {
      const tabIdx = list.tabs.findIndex((t) => containsRef(t.root, ref));
      if (tabIdx >= 0) {
        const cur = list.tabs[tabIdx]!;
        const updated = cur.activeRef === ref ? cur : { ...cur, activeRef: ref };
        if (updated !== cur) {
          list.tabs = list.tabs.map((t, i) => (i === tabIdx ? updated : t));
          shellTabs.set(list.tabs);
        }
        list.activeTabId = updated.id;
        activeTabId.set(updated.id);
      }
    }
    selectedShellRef.set(ref);
  };

  const selectTab = (tabId: string) => {
    if (!scope) return;
    const list = inventory(scope.sessionId);
    const tab = list.tabs.find((t) => t.id === tabId);
    if (!tab) return;
    list.activeTabId = tab.id;
    list.selected = tab.activeRef;
    activeTabId.set(tab.id);
    selectedShellRef.set(tab.activeRef);
    const model = models.get(tab.activeRef);
    if (model) model.focusRequested.set(true);
  };

  const focusPane = (ref: string, requestFocus = true) => {
    if (!scope) return;
    choose(ref);
    if (requestFocus) {
      const model = models.get(ref);
      if (model) model.focusRequested.set(true);
    }
  };

  const admitShell = (list: Inventory, entry: ResourceUpdate) => {
    const ref = entry.result.ref;
    if (list.autoClosed.has(ref)) return;
    if (watch?.dismissed.has(ref)) {
      if (!terminalRunning(entry)) watch.dismissed.delete(ref);
      return;
    }
    let number = list.numbers.get(ref);
    if (!number) {
      if (!terminalRunning(entry)) return;
      number = list.next++;
      list.numbers.set(ref, number);
    }
    return number;
  };

  const raiseAttention = (kind: TerminalAttention) => {
    if (options.active() === 'terminals') return;
    const prev = attention();
    // Danger takes precedence over success/accent until the user visits Terminal.
    if (prev === 'danger' && kind !== 'danger') return;
    attention.set(kind);
  };

  const accept = (
    resources: ResourceUpdate[],
    launched = false,
    placement?: { ref: string; target: PendingPlacement } | null,
  ) => {
    if (!scope) return;
    const list = inventory(scope.sessionId);
    const previous = new Map(
      launched ? [] : entries().map((row) => [row.value().result.ref, row] as const),
    );
    const users = new Map(shells().map((row) => [row.value().result.ref, row]));
    const agents: TerminalRow[] = [];
    const cleanExited: string[] = [];

    for (const entry of resources.sort(
      (a, b) => a.result.startedAt - b.result.startedAt || a.result.ref.localeCompare(b.result.ref),
    )) {
      if (entry.sessionId !== scope.sessionId || entry.result.kind !== 'shell_run') continue;
      const ref = entry.result.ref;
      if (personal(entry)) {
        const number = admitShell(list, entry);
        if (!number) continue;
        const row = users.get(ref);
        const wasRunning = row ? terminalRunning(row.value()) : false;
        if (!row) users.set(ref, { value: signal(entry), number });
        else if (row.value().result.revision <= entry.result.revision) row.value.set(entry);

        if (wasRunning && !terminalRunning(entry)) {
          if (entry.result.status === 'completed' && entry.result.exitCode === 0) {
            cleanExited.push(ref);
          } else {
            raiseAttention('danger');
          }
        }
      } else if (!scopeHumanOnly && entry.initiator === 'agent') {
        const row = previous.get(ref) ?? { value: signal(entry) };
        row.value.set(entry);
        agents.push(row);
      }
      models.get(ref)?.update(entry);
    }

    if (!launched) entries.set(agents);
    for (const ref of cleanExited) {
      list.autoClosed.add(ref);
      list.numbers.delete(ref);
      users.delete(ref);
      models.get(ref)?.dispose();
    }

    const next = Array.from(users.values()).sort((a, b) => a.number - b.number);
    shells.set(next);
    syncTabs(
      list,
      next.map((r) => r.value().result.ref),
      placement,
    );
    if (cleanExited.length > 0 && !next.length && !list.all && !list.launch) {
      options.empty(scope.sessionId);
    }
  };

  const pages = async (
    sessionId: string,
    humanOnly: boolean,
    page: TerminalPage,
    current: () => boolean,
  ) => {
    const resources = [...page.resources];
    for (let offset = page.nextOffset ?? null; offset !== null && current(); ) {
      const more = completed(
        await host.query('terminal', 'list', { sessionId, offset, humanOnly }),
      );
      if (more.revision !== page.revision) return null;
      resources.push(...more.resources);
      offset = more.nextOffset ?? null;
    }
    return resources;
  };

  const stopList = () => {
    stop(watch);
    watch = null;
    listState.set('idle');
  };

  const follow = (session: string) => {
    stop(watch);
    const run: ListWatch = { closed: false, stream: null, dismissed: new Set() };
    watch = run;
    const current = () => owns(session) && observe() && watch === run && !run.closed;
    error.set('');
    void (async () => {
      try {
        for (let reconnects = 0; current(); ) {
          try {
            listState.set('loading');
            const expectedHumanOnly = scopeHumanOnly;
            const opened = await host.subscribe('terminal', 'watchList', {
              sessionId: session,
              offset: 0,
              humanOnly: expectedHumanOnly,
            });
            if (!current()) {
              await opened.close();
              return;
            }
            run.stream = opened;
            try {
              for (;;) {
                const outcome = await opened.next();
                if (!current()) return;
                if (!outcome) {
                  if (reconnects < 5) {
                    reconnects += 1;
                    if (reconnects > 1)
                      await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
                    break;
                  }
                  throw new UiError('The Host closed the terminal list.');
                }
                reconnects = 0;
                const resources = await pages(
                  session,
                  expectedHumanOnly,
                  completed(outcome),
                  current,
                );
                if (!current()) return;
                if (!resources) continue;
                accept(resources);
                listState.set('ready');
              }
            } finally {
              if (run.stream === opened) {
                run.stream = null;
                await opened.close().catch(closeError);
              }
            }
          } catch (reason) {
            if (!current()) return;
            if (isObservationCancelled(reason) && reconnects < 5) {
              reconnects += 1;
              if (reconnects > 1)
                await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
              continue;
            }
            throw reason;
          }
        }
      } catch (reason) {
        if (current()) {
          console.warn('Could not load conversation terminals:', reason);
          wantShell.set(false);
          error.set(new UiError('Could not load terminals. Refresh to try again.'));
          listState.set('idle');
        }
      } finally {
        stop(run);
        if (watch === run) watch = null;
      }
    })();
  };

  const modelFor = (entry: ResourceUpdate) => {
    const owner = scope!;
    const ref = entry.result.ref;
    let model = models.get(ref);
    if (!model) {
      model = createTerminal(
        host,
        entry,
        owner,
        {
          admitted: () =>
            scope === owner &&
            owns(entry.sessionId) &&
            known() &&
            !pending().length &&
            (entry.initiator === 'agent' || (!closingAll() && !closing().has(ref))),
          mutate,
          onSignal: (kind) => {
            if (entry.initiator === 'user') raiseAttention(kind);
          },
          removed: () => {
            models.delete(ref);
            modelVersion.set(modelVersion() + 1);
          },
        },
        initialSize,
      );
      models.set(ref, model);
      modelVersion.set(modelVersion() + 1);
    }
    return model;
  };

  const modelForRef = (ref: string): TerminalModel | null => {
    modelVersion();
    const existing = models.get(ref);
    if (existing) return existing;
    const row = shells().find((s) => s.value().result.ref === ref);
    if (!row || !scope) return null;
    return modelFor(row.value());
  };

  const open = (entry: ResourceUpdate) => {
    if (!scope || !owns(entry.sessionId)) return;
    if (entry.initiator === 'agent') {
      const existing = agent();
      if (existing?.target.ref !== entry.result.ref) {
        existing?.dispose();
        agent.set(modelFor(entry));
      } else {
        existing.update(entry);
      }
      const activeAgent = agent();
      if (activeAgent?.entry().result.awaitingInput) {
        activeAgent.focusRequested.set(true);
        activeAgent.takeControl();
      }
    } else if (personal(entry) && shells().some((s) => s.value().result.ref === entry.result.ref)) {
      choose(entry.result.ref);
      const model = models.get(entry.result.ref) ?? modelFor(entry);
      model.focusRequested.set(true);
    }
  };

  const clearAgent = () => {
    agent()?.dispose();
    agent.set(null);
  };

  const syncSession = (sessionId: string | null, humanOnly = isHumanOnly()) => {
    if (sessionId === (scope?.sessionId ?? null) && humanOnly === scopeHumanOnly) return;
    scopeHumanOnly = humanOnly;
    wantShell.set(false);
    stopList();
    for (const model of [...models.values()]) model.dispose();
    models.clear();
    modelVersion.set(modelVersion() + 1);
    agent.set(null);
    selected.set(null);
    selectedShellRef.set(null);
    shells.set([]);
    shellTabs.set([]);
    activeTabId.set(null);
    attention.set(null);
    pendingCloseConfirm.set(null);
    scope = sessionId ? host.session(sessionId) : null;
    entries.set([]);
    error.set('');
    recovering.set(false);
    pending.set([]);
    known.set(false);
    const owner = scope;
    if (sessionId && owner && nativeTerminal) {
      changed(inventory(sessionId));
      void refreshPending(sessionId, owner).catch((reason) => {
        if (scope === owner) error.set(reason);
      });
    }
  };

  effect(() => {
    const session = options.sessionId();
    const humanOnly = isHumanOnly();
    const observing = observe();
    untracked(() => {
      syncSession(session, humanOnly);
      if (session && observing) {
        if (!watch) follow(session);
      } else stopList();
    });
  });

  // Keep personal shells live across Stage tab switches (zero unmount, zero flicker).
  effect(() => {
    const section = options.active();
    const kept = personalKeptAlive();
    const curRef = activePaneRef();
    const allShells = shells();
    const command = section === 'agent-terminals' ? agent() : null;
    const ready = listState() === 'ready';
    untracked(() => {
      if (section === 'agent-terminals' && command) {
        if (selected() !== command) {
          if (selected()?.agentOwned()) selected()?.suspend();
          selected.set(command);
        }
        if (command.entry().result.awaitingInput) command.focusRequested.set(true);
        command.activate();
      } else {
        const currentAgent = agent();
        if (currentAgent) currentAgent.suspend();
        const row =
          kept && !closingAll() ? allShells.find((s) => s.value().result.ref === curRef) : null;
        const nextModel = row ? modelFor(row.value()) : null;
        if (selected() !== nextModel) {
          selected.set(nextModel);
          if (section === 'terminals' && nextModel) nextModel.focusRequested.set(true);
        }
      }

      if (kept && !closingAll() && ready) {
        for (const s of allShells) {
          modelFor(s.value()).activate();
        }
      } else if (!kept) {
        for (const [ref, model] of models) {
          if (!model.agentOwned()) {
            model.suspend();
          }
          void ref;
        }
      }
    });
  });

  const refresh = () => {
    const owner = scope;
    if (!owner || !owns(owner.sessionId)) return;
    const selectedSession = owner.sessionId;
    if (nativeTerminal) {
      void refreshPending(selectedSession, owner).catch((reason) => {
        if (owns(selectedSession) && scope === owner) error.set(reason);
      });
    }
    if (observe()) follow(selectedSession);
  };

  const ensureShell = () => {
    const session = options.sessionId();
    if (!nativeTerminal || !session) return;
    syncSession(session);
    if (!watch) follow(session);
    if (starting() || closingAll() || closing().size) return;
    if (!shells().length) wantShell.set(true);
    else {
      const current = selected();
      if (current && !current.agentOwned()) current.focusRequested.set(true);
    }
  };

  const startWith = (opts?: {
    cwd?: string;
    placement?: PendingPlacement;
  }): Promise<ResourceUpdate | null> => {
    const owner = scope;
    if (!owner || !owns(owner.sessionId) || !known() || pending().length) {
      return Promise.resolve(null);
    }
    const sessionId = owner.sessionId;
    const list = inventory(sessionId);
    if (list.launch || list.all) return Promise.resolve(null);
    wantShell.set(false);
    if (!watch && observe()) follow(sessionId);
    else error.set('');
    list.pendingPlacement = opts?.placement ?? { kind: 'tab' };
    let launched: ResourceUpdate | null = null;
    const task = (async () => {
      try {
        const payload = {
          sessionId,
          size: initialSize,
          ...(opts?.cwd ? { cwd: opts.cwd } : {}),
          ...(scopeHumanOnly ? { humanOnly: true } : {}),
        };
        const entry = completed(await mutate(owner, 'start', payload));
        if (!owns(sessionId) || scope !== owner) return null;
        if (entry.sessionId !== sessionId || !personal(entry))
          throw new UiError('Invalid terminal receipt.');
        // When restarting an exited pane, a Host receipt with status === 'failed' (e.g. pty::spawn
        // failure without RPC throw) must preserve the original failed pane instead of replacing it.
        if (opts?.placement?.kind === 'replace' && !terminalRunning(entry)) {
          error.set(new UiError('Could not control the terminal.'));
          return null;
        }
        launched = entry;
        if (!list.numbers.has(entry.result.ref)) list.numbers.set(entry.result.ref, list.next++);
        // If watchList already placed this exact ref via pendingPlacement, pass null to avoid duplicate placement.
        const alreadyPlaced = list.tabs.some((t) => containsRef(t.root, entry.result.ref));
        accept(
          [entry],
          true,
          alreadyPlaced
            ? null
            : opts?.placement
              ? { ref: entry.result.ref, target: opts.placement }
              : { ref: entry.result.ref, target: { kind: 'tab' } },
        );
        if (!list.all) open(entry);
        return entry;
      } catch (reason) {
        if (scope === owner) error.set(reason);
        return null;
      } finally {
        list.pendingPlacement = null;
        list.launch = null;
        changed(list);
      }
    })();
    list.launch = task.then(() => undefined);
    changed(list);
    return task.then((entry) => entry ?? launched);
  };

  const start = () => startWith({ placement: { kind: 'tab' } });

  const openShellInDir = (cwd?: string) =>
    startWith({ ...(cwd ? { cwd } : {}), placement: { kind: 'tab' } });

  const splitFocused = (direction: SplitDirection) => {
    const targetRef = activePaneRef();
    if (!targetRef) return start();
    const curModel = models.get(targetRef);
    const cwd = curModel?.liveCwd() || undefined;
    return startWith({
      ...(cwd ? { cwd } : {}),
      placement: { kind: 'split', targetRef, direction },
    });
  };

  const toggleZoom = (ref?: string) => {
    if (!scope) return;
    const list = inventory(scope.sessionId);
    const tab = activeTab();
    if (!tab) return;
    const refs = collectRefs(tab.root);
    if (refs.length <= 1) return;
    const target = ref ?? tab.activeRef;
    const nextZoom = tab.zoomedRef === target ? null : target;
    list.tabs = list.tabs.map((t) => (t.id === tab.id ? { ...t, zoomedRef: nextZoom } : t));
    shellTabs.set(list.tabs);
  };

  const moveFocus = (dir: NavDirection) => {
    const tab = activeTab();
    if (!tab || tab.zoomedRef) return;
    const neighbor = findNeighbor(tab.root, tab.activeRef, dir);
    if (neighbor) focusPane(neighbor, true);
  };

  const updateSplitRatio = (tabId: string, splitId: string, ratio: number) => {
    if (!scope) return;
    const list = inventory(scope.sessionId);
    list.tabs = list.tabs.map((t) =>
      t.id === tabId ? { ...t, root: setSplitRatio(t.root, splitId, ratio) } : t,
    );
    shellTabs.set(list.tabs);
  };

  effect(() => {
    if (!wantShell()) return;
    if (options.active() !== 'terminals' || shells().length) {
      wantShell.set(false);
      return;
    }
    if (listState() === 'ready' && known() && !pending().length && !recovering()) untracked(start);
  });

  const dismiss = (list: Inventory, target: TerminalTarget) => {
    list.numbers.delete(target.ref);
    if (scope?.sessionId !== target.sessionId || !alive) {
      if (list.selected === target.ref) list.selected = null;
      return;
    }
    const current = shells();
    const index = current.findIndex((s) => s.value().result.ref === target.ref);
    if (index < 0 || terminalRunning(current[index]!.value())) watch?.dismissed.add(target.ref);
    if (index < 0) return;
    const next = current.filter((_, i) => i !== index);
    shells.set(next);
    models.get(target.ref)?.dispose();
    syncTabs(
      list,
      next.map((r) => r.value().result.ref),
    );
    if (!next.length && !list.all && !list.launch) options.empty(target.sessionId);
  };

  const closeOne = (owner: ScopedHost, list: Inventory, entry: ResourceUpdate) => {
    const target: TerminalTarget = {
      sessionId: owner.sessionId,
      ref: entry.result.ref,
      humanOnly: entry.visibility === 'user',
    };
    const pendingClose = list.closing.get(target.ref);
    if (pendingClose) return pendingClose;
    const done = Promise.resolve().then(async () => {
      try {
        if (list.launch) await list.launch;
        const current =
          scope === owner
            ? (shells()
                .find((row) => row.value().result.ref === target.ref)
                ?.value() ?? entry)
            : entry;
        const resource = terminalRunning(current)
          ? completed(await mutate(owner, 'stop', target)).resource
          : current;
        confirmedExit(target, entry, resource);
        dismiss(list, target);
        return true;
      } catch (reason) {
        if (scope === owner) error.set(reason);
        if (scope !== owner || options.active() !== 'terminals') options.report(reason);
        return false;
      } finally {
        list.closing.delete(target.ref);
        changed(list);
      }
    });
    list.closing.set(target.ref, done);
    changed(list);
    return done;
  };

  const closeShell = (target: TerminalTarget) => {
    const owner = scope;
    if (!owner || !owns(target.sessionId)) return;
    const list = inventory(target.sessionId);
    const entry = shells()
      .find((s) => s.value().result.ref === target.ref)
      ?.value();
    if (list.all || !entry || !personal(entry)) return;
    wantShell.set(false);
    error.set('');
    return closeOne(owner, list, entry);
  };

  const closeTab = async (tabId: string) => {
    const owner = scope;
    if (!owner) return;
    const list = inventory(owner.sessionId);
    const tab = list.tabs.find((t) => t.id === tabId);
    if (!tab) return;
    for (const ref of collectRefs(tab.root)) {
      await closeShell({ sessionId: owner.sessionId, ref });
    }
  };

  const closeFocusedPane = () => {
    const owner = scope;
    const ref = activePaneRef();
    if (!owner || !ref) return;
    return closeShell({ sessionId: owner.sessionId, ref });
  };

  const paneHasRunningCommand = (ref: string) => {
    const m = models.get(ref);
    return Boolean(m && m.running() && m.commandRunning());
  };

  const requestClosePane = (explicitRef?: string) => {
    const owner = scope;
    if (!owner || !owns(owner.sessionId)) return;
    const ref = explicitRef ?? activePaneRef();
    if (!ref) {
      // If a launch is in flight while shells() is still empty, stop it cleanly instead of leaving an orphan PTY.
      if (starting()) void closeAll(owner.sessionId);
      return;
    }
    if (paneHasRunningCommand(ref)) {
      pendingCloseConfirm.set({ kind: 'pane', sessionId: owner.sessionId, ref });
      return;
    }
    void closeShell({ sessionId: owner.sessionId, ref });
  };

  const requestCloseTab = (tabId: string) => {
    const owner = scope;
    if (!owner || !owns(owner.sessionId)) return;
    const list = inventory(owner.sessionId);
    const tab = list.tabs.find((t) => t.id === tabId);
    if (!tab) return;
    const refs = collectRefs(tab.root);
    if (refs.some(paneHasRunningCommand)) {
      pendingCloseConfirm.set({ kind: 'tab', sessionId: owner.sessionId, tabId });
      return;
    }
    void closeTab(tabId);
  };

  const requestCloseAll = (sessionId: string) => {
    const owner = scope;
    if (!owner || !owns(sessionId)) return;
    const refs = shells().map((s) => s.value().result.ref);
    if (refs.some(paneHasRunningCommand)) {
      pendingCloseConfirm.set({ kind: 'all', sessionId });
      return;
    }
    void closeAll(sessionId);
  };

  const confirmPendingClose = () => {
    const req = pendingCloseConfirm();
    pendingCloseConfirm.set(null);
    if (!req || !owns(req.sessionId)) return;
    if (req.kind === 'pane') {
      void closeShell({ sessionId: req.sessionId, ref: req.ref });
    } else if (req.kind === 'tab') {
      void closeTab(req.tabId);
    } else {
      void closeAll(req.sessionId);
    }
  };

  const cancelPendingClose = () => {
    pendingCloseConfirm.set(null);
  };

  const restartShell = async (ref: string) => {
    const owner = scope;
    if (!owner) return;
    const list = inventory(owner.sessionId);
    const prevModel = models.get(ref);
    const cwd = prevModel?.liveCwd() || undefined;
    const created = await startWith({
      ...(cwd ? { cwd } : {}),
      placement: { kind: 'replace', targetRef: ref },
    });
    // Only dismiss the exited pane once the replacement PTY actually started.
    if (created && owns(owner.sessionId) && scope === owner) {
      dismiss(list, { sessionId: owner.sessionId, ref });
    }
  };

  const closeAll = async (sessionId: string) => {
    const owner = scope;
    if (!owner || !owns(sessionId)) return;
    const ownerHumanOnly = scopeHumanOnly;
    const list = inventory(sessionId, ownerHumanOnly);
    if (list.all) return;
    wantShell.set(false);
    list.all = true;
    const inFlight = new Map(list.closing);
    changed(list);
    error.set('');
    try {
      if (list.launch) await list.launch;
      let ok = true;
      for (const done of inFlight.values()) if (!(await done)) ok = false;
      if (scope === owner && !known()) await refreshPending(sessionId, owner);
      if (scope === owner && pending().length) throw new ActionPending();
      const first = completed(
        await host.query('terminal', 'list', {
          sessionId,
          offset: 0,
          humanOnly: ownerHumanOnly,
        }),
      );
      const resources = await pages(sessionId, ownerHumanOnly, first, () => true);
      if (!resources) throw new UiError('Could not load terminals. Refresh to try again.');
      if (scope === owner && scopeHumanOnly === ownerHumanOnly) accept(resources);
      const targets =
        scope === owner && scopeHumanOnly === ownerHumanOnly
          ? shells().map((row) => row.value())
          : resources.filter(
              (entry) =>
                entry.sessionId === sessionId &&
                personal(entry, ownerHumanOnly) &&
                (terminalRunning(entry) || list.numbers.has(entry.result.ref)),
            );
      for (const entry of targets) {
        if (!inFlight.has(entry.result.ref) && !(await closeOne(owner, list, entry))) ok = false;
      }
      if (ok && scope === owner && !shells().length) options.empty(sessionId);
    } catch (reason) {
      if (scope === owner) error.set(reason);
      if (scope !== owner || options.active() !== 'terminals') options.report(reason);
    } finally {
      list.all = false;
      changed(list);
    }
  };

  const recover = async (target: { sessionId: string; id: string; abandon: boolean }) => {
    const owner = scope;
    if (
      !owner ||
      !owns(target.sessionId) ||
      recovering() ||
      !pending().some((item) => item.id === target.id)
    )
      return;
    recovering.set(true);
    error.set('');
    try {
      if (target.abandon) await abandonTerminal(owner, target.id);
      else {
        const reply: OperationReply = await recoverTerminal(owner, target.id);
        if (reply.receipt.kind !== 'recorded' || reply.receipt.outcome.kind !== 'returned')
          throw new Error(
            `Terminal recovery: no returned result (${reply.receipt.kind === 'recorded' ? reply.receipt.outcome.kind : reply.receipt.kind})`,
          );
        if (reply.receipt.outcome.result.kind === 'failure')
          throw new Error(reply.receipt.outcome.result.diagnostic);
      }
      if (owns(target.sessionId) && scope === owner && observe()) follow(target.sessionId);
    } catch (reason) {
      if (owns(target.sessionId) && scope === owner) error.set(reason);
    } finally {
      await refreshPending(target.sessionId, owner).catch((reason) => {
        if (owns(target.sessionId) && scope === owner) error.set(reason);
      });
      if (owns(target.sessionId) && scope === owner) recovering.set(false);
    }
  };

  createPendingRecovery({
    pending: () => !known() || pending().length > 0,
    blocked: () => !nativeTerminal || starting() || closingAll() || recovering() || !observe(),
    recover: async () => {
      const owner = scope;
      if (!owner) return;
      const selectedSession = owner.sessionId;
      await refreshPending(selectedSession, owner);
      if (!owns(selectedSession) || scope !== owner) return;
      for (const original of pending())
        await recover({ sessionId: selectedSession, id: original.id, abandon: false });
    },
  });

  cleanup(() => {
    alive = false;
    stop(watch);
    for (const model of [...models.values()]) model.dispose();
    models.clear();
  });

  return {
    entries,
    shells,
    shellTabs,
    activeTabId,
    activeTab,
    activePaneRef,
    selected,
    selectedShellRef,
    modelForRef,
    selectTab,
    focusPane,
    closing,
    closingAll,
    closeAll,
    closeShell,
    closeTab,
    closeFocusedPane,
    requestClosePane,
    requestCloseTab,
    requestCloseAll,
    pendingCloseConfirm,
    confirmPendingClose,
    cancelPendingClose,
    restartShell,
    splitFocused,
    openShellInDir,
    toggleZoom,
    moveFocus,
    updateSplitRatio,
    clearAgent,
    syncSession,
    attention,
    clearAttention,
    fontSize,
    zoomIn,
    zoomOut,
    resetZoom,
    optionAsAlt,
    error: () => renderText(errorText(error(), 'Could not complete the terminal command.')),
    loading,
    starting,
    opening: () => loading() || wantShell() || starting(),
    ensureShell,
    pending,
    recovering,
    known,
    start,
    refresh,
    recover,
    open,
    setInitialSize,
  };
}

function createTerminal(
  host: Host,
  initial: ResourceUpdate,
  scope: ScopedHost,
  hooks: {
    admitted(): boolean;
    mutate: typeof terminalMutation;
    onSignal(kind: TerminalAttention): void;
    removed(): void;
  },
  startSize: TerminalSize,
) {
  const entry = signal(initial);
  const oscTitle = signal('');
  const oscCwd = signal('');
  const commandRunning = signal(false);
  const lastExitCode = signal<number | null>(null);
  let lastDoneSeq = 0;
  let lastBellSeq = 0;

  let repaint: (() => void) | undefined;
  let frame: ReturnType<typeof requestAnimationFrame> | undefined;
  const invalidate = () => {
    if (frame !== undefined || !repaint) return;
    frame = requestAnimationFrame(() => {
      frame = undefined;
      repaint?.();
    });
  };
  const present = (refresh?: () => void) => {
    if (frame !== undefined) cancelAnimationFrame(frame);
    frame = undefined;
    repaint = refresh;
    repaint?.();
  };
  const focusRequested = signal(false);
  const state = signal<'idle' | 'loading' | 'live' | 'closed' | 'unavailable' | 'failed'>('idle');
  const error = signal<unknown>('');
  const refusal = signal<{ reason: unknown } | null>(null);
  const stopping = signal(false);
  const grid = nativeTerminal && initial.result.mode === 'pty' ? new TerminalGrid(startSize) : null;
  const target: TerminalTarget = {
    sessionId: initial.sessionId,
    ref: initial.result.ref,
    humanOnly: initial.visibility === 'user',
  };
  let alive = true;
  const active = signal(false);
  let after = 0;
  let reading: Watch<unknown> | null = null;
  let observing: Watch<unknown> | null = null;
  let retained: Watch<unknown> | null = null;
  type Lease = {
    opening: ReturnType<typeof host.subscribe<'terminal', 'acquire'>> | null;
    id: string | null;
    next: number;
    held: boolean;
    queue: ReturnType<typeof controlQueue>;
  };
  let lease: Lease | null = null;
  let releasing: Promise<void> | null = null;
  let size: TerminalSize = startSize;
  let sending = false;
  const local = () => entry().ownership.kind === 'local';
  const agentOwned = () => initial.initiator === 'agent';
  const awaitingInput = () => Boolean(entry().result.awaitingInput);
  const handoverControllable = () => !agentOwned() || awaitingInput();
  const acquirable = () =>
    alive &&
    active() &&
    !refusal() &&
    (state() === 'loading' || state() === 'live') &&
    !stopping() &&
    handoverControllable() &&
    hooks.admitted() &&
    local() &&
    entry().result.status === 'running' &&
    entry().result.mode === 'pty';
  const controllable = () => state() === 'live' && acquirable();

  const release = () => {
    const previous = lease;
    lease = null;
    if (!previous?.opening) return;
    const opening = previous.opening;
    releasing = (async () => {
      try {
        if (previous.held && previous.id)
          completed(await hooks.mutate(scope, 'release', { target, controllerId: previous.id }));
      } catch (reason) {
        if (acquirable() && !lease) refusal.set({ reason });
        else console.warn('Could not release terminal control:', reason);
      } finally {
        const stream = await opening;
        await stream.close();
      }
    })()
      .catch(closeError)
      .finally(() => {
        releasing = null;
      });
  };
  const resetControl = () => {
    release();
    refusal.set(null);
  };
  const refuse = (reason: unknown) => {
    release();
    refusal.set({ reason });
  };
  const fail = (reason: unknown) => {
    if (!alive || !active()) return;
    error.set(reason);
    state.set('failed');
    resetControl();
  };

  const snapshot = () => {
    if (!alive || !active() || terminalRunning(entry()) || retained) return;
    const run: Watch<unknown> = { closed: false, stream: null };
    retained = run;
    grid?.discardDisplay();
    void (async () => {
      try {
        const opened = await host.subscribe('terminal', 'readDisplay', target);
        if (!alive || !active() || retained !== run) {
          await opened.close();
          return;
        }
        run.stream = opened;
        let installed = false;
        for (;;) {
          const value = await opened.next();
          if (!alive || !active() || run.closed || retained !== run) return;
          if (!value) break;
          installed = grid!.displayPart(completed(value)) || installed;
        }
        await opened.close();
        run.stream = null;
        if (!alive || !active() || run.closed || retained !== run) return;
        if (!installed) throw new UiError('The retained terminal display did not complete.');
        invalidate();
        state.set('closed');
      } catch (reason) {
        if (!run.closed && alive && active()) {
          console.warn('Could not read terminal output:', reason);
          fail(new UiError('Could not read terminal output. Try reconnecting.'));
        }
      } finally {
        stop(run);
        if (retained === run) {
          grid?.discardDisplay();
          retained = null;
        }
      }
    })();
  };

  const observe = () => {
    const run: Watch<unknown> = { closed: false, stream: null };
    observing = run;
    void (async () => {
      let reconnects = 0;
      try {
        while (alive && active() && !run.closed && observing === run) {
          let opened: Awaited<ReturnType<typeof host.subscribe<'terminal', 'watch'>>> | null = null;
          let retry = false;
          try {
            opened = await host.subscribe('terminal', 'watch', target);
            if (!alive || !active() || run.closed || observing !== run) return;
            run.stream = opened;
            for (;;) {
              const value = await opened.next();
              if (!alive || !active() || run.closed || observing !== run) return;
              if (!value) {
                if (reconnects < 5) {
                  retry = true;
                  break;
                }
                throw new UiError('The Host closed output without an end marker.');
              }
              reconnects = 0;
              const next = completed(value);
              if (next.result.revision >= entry().result.revision) {
                const wasControllable = handoverControllable();
                entry.set(next);
                const nowControllable = handoverControllable();
                if (!wasControllable && nowControllable) {
                  focusRequested.set(true);
                  acquireRequested();
                } else if (wasControllable && !nowControllable) {
                  resetControl();
                }
              }
              if (!terminalRunning(next)) {
                resetControl();
                if (state() === 'unavailable') snapshot();
                return;
              }
            }
          } catch (reason) {
            if (run.closed || !alive || !active || observing !== run) return;
            if (isObservationCancelled(reason) && reconnects < 5) {
              retry = true;
            } else {
              console.warn('Could not observe terminal:', reason);
              fail(new UiError('Could not read terminal output. Try reconnecting.'));
              return;
            }
          } finally {
            if (run.stream === opened) run.stream = null;
            await opened?.close().catch(closeError);
          }
          if (!retry) return;
          const delay = 250 * 2 ** reconnects;
          reconnects += 1;
          await new Promise((resolve) => setTimeout(resolve, delay));
        }
      } finally {
        stop(run);
        if (observing === run) observing = null;
      }
    })();
  };

  const follow = () => {
    if (!alive || !active() || reading) return;
    if (!grid) {
      state.set('live');
      return;
    }
    if (state() === 'closed') return;
    if (state() === 'unavailable') {
      if (!observing) observe();
      snapshot();
      return;
    }
    const run: Watch<unknown> = { closed: false, stream: null };
    reading = run;
    state.set('loading');
    error.set('');
    void (async () => {
      let reconnects = 0;
      try {
        while (alive && active() && !run.closed && reading === run) {
          let opened: Awaited<ReturnType<typeof host.subscribe<'terminal', 'watchOutput'>>> | null =
            null;
          let retry = false;
          try {
            opened = await host.subscribe('terminal', 'watchOutput', { target, after });
            if (!alive || !active() || run.closed || reading !== run) return;
            run.stream = opened;
            for (;;) {
              const value = await opened.next();
              if (!alive || !active() || run.closed || reading !== run) return;
              if (!value) {
                if (reconnects < 5) {
                  retry = true;
                  break;
                }
                throw new UiError('The Host closed output without an end marker.');
              }
              reconnects = 0;
              const event = completed(value);
              const applied = grid.apply(event) as GridApplyResult;
              after = applied.after;
              if (typeof applied.title === 'string' && applied.title !== oscTitle()) {
                oscTitle.set(applied.title);
              }
              if (typeof applied.cwd === 'string' && applied.cwd !== oscCwd()) {
                oscCwd.set(applied.cwd);
              }
              if (
                typeof applied.commandRunning === 'boolean' &&
                applied.commandRunning !== commandRunning()
              ) {
                commandRunning.set(applied.commandRunning);
              }
              if (applied.lastExitCode !== undefined && applied.lastExitCode !== lastExitCode()) {
                lastExitCode.set(applied.lastExitCode);
              }
              if (
                typeof applied.commandDoneSeq === 'number' &&
                applied.commandDoneSeq > lastDoneSeq
              ) {
                lastDoneSeq = applied.commandDoneSeq;
                hooks.onSignal(
                  applied.lastExitCode != null && applied.lastExitCode !== 0 ? 'danger' : 'success',
                );
              }
              if (typeof applied.bellSeq === 'number' && applied.bellSeq > lastBellSeq) {
                lastBellSeq = applied.bellSeq;
                hooks.onSignal('accent');
              }
              invalidate();
              if (event.kind === 'unavailable') {
                state.set('unavailable');
                resetControl();
                if (!observing) observe();
                snapshot();
                return;
              }
              state.set(event.kind === 'closed' ? 'closed' : 'live');
              if (event.kind === 'closed') {
                resetControl();
                return;
              }
              if (lease?.held) void pump();
            }
          } catch (reason) {
            if (run.closed || !alive || !active || reading !== run) return;
            if (isObservationCancelled(reason) && reconnects < 5) {
              retry = true;
            } else {
              console.warn('Could not read terminal output:', reason);
              fail(new UiError('Could not read terminal output. Try reconnecting.'));
              return;
            }
          } finally {
            if (run.stream === opened) run.stream = null;
            await opened?.close().catch(closeError);
          }
          if (!retry) return;
          const delay = 250 * 2 ** reconnects;
          reconnects += 1;
          await new Promise((resolve) => setTimeout(resolve, delay));
        }
      } finally {
        stop(run);
        if (reading === run) reading = null;
      }
    })();
  };

  const pump = async () => {
    const owner = lease;
    if (sending || !owner || !owner.held || !owner.id) return;
    sending = true;
    try {
      while (lease === owner && controllable()) {
        const batch = owner.queue.take();
        if (!batch) break;
        const receipt: TerminalControlReceipt = completed(
          await host.query('terminal', 'control', {
            controller: { target, controllerId: owner.id },
            sequence: owner.next,
            ...batch,
          }),
        );
        if (lease !== owner) return;
        if (receipt.controllerId !== owner.id || receipt.sequence !== owner.next)
          throw new UiError('Invalid terminal receipt.');
        owner.next++;
      }
    } catch (reason) {
      if (lease === owner) refuse(reason);
    } finally {
      sending = false;
      if (lease && lease !== owner && lease.held) void pump();
    }
  };

  const acquire = async () => {
    if (!acquirable() || lease) return;
    const owner: Lease = {
      opening: null,
      id: null,
      next: 1,
      held: false,
      queue: controlQueue(),
    };
    owner.queue.resize(size);
    lease = owner;
    error.set('');
    let opened;
    try {
      while (releasing) await releasing;
      if (lease !== owner || !acquirable()) return;
      owner.opening = host.subscribe('terminal', 'acquire', target);
      opened = await owner.opening;
      if (lease !== owner || !acquirable()) return;
      for (;;) {
        const outcome = await opened.next();
        if (lease !== owner) return;
        if (!outcome) throw new UiError('Terminal input control was released by the Host.');
        const held = completed(outcome);
        if (!held.held || held.nextSequence == null)
          throw new UiError('Another controller owns this terminal.');
        const output = held.resource.result.output;
        if (output?.mode !== 'pty') throw new UiError('Invalid terminal receipt.');
        owner.queue.confirmSize(output);
        owner.id = held.controllerId;
        owner.next = held.nextSequence;
        owner.held = true;
        void pump();
      }
    } catch (reason) {
      if (!opened) owner.opening = null;
      if (lease === owner) refuse(reason);
    } finally {
      if (lease === owner) release();
    }
  };

  const acquireRequested = () => {
    if (focusRequested()) void acquire();
  };
  const overflow = () =>
    refuse(new UiError('Terminal input queue is full. Reconnect to continue.'));

  const data = (bytes: string) => {
    if (!bytes || !controllable()) return;
    if (!lease) void acquire();
    if (!lease) return;
    if (!lease.queue.addData(bytes)) overflow();
    else if (lease.held) void pump();
  };
  const action = (item: RawAction) => {
    if (!controllable()) return;
    if (!lease) {
      if (item.type === 'mouse' && item.event !== 'press') return;
      void acquire();
    }
    if (!lease) return;
    if (!lease.queue.addAction(item)) overflow();
    else if (lease.held) void pump();
  };

  const suspend = () => {
    active.set(false);
    focusRequested.set(false);
    if (state() === 'live' || state() === 'loading') state.set('idle');
    stop(reading);
    reading = null;
    stop(observing);
    observing = null;
    stop(retained);
    retained = null;
    grid?.discardDisplay();
    resetControl();
  };

  const model = {
    target,
    entry,
    oscTitle,
    oscCwd,
    liveCwd: () => oscCwd() || entry().result.cwd || '',
    commandRunning,
    lastExitCode,
    present,
    grid,
    state,
    error: () =>
      renderText(errorText(refusal()?.reason ?? error(), 'Could not control the terminal.')),
    stopping,
    running: () => terminalRunning(entry()),
    agentOwned,
    canStop: () => nativeTerminal && agentOwned() && local() && terminalRunning(entry()),
    focusRequested,
    controllable,
    canRetry: () =>
      state() === 'failed' ||
      (handoverControllable() && Boolean(refusal()) && terminalRunning(entry())),
    update(value: ResourceUpdate) {
      if (alive && value.sessionId === target.sessionId && value.result.ref === target.ref) {
        const prev = entry();
        if (value.result.revision < prev.result.revision) return;
        const startingNow = prev.result.status === 'starting';
        const wasControllable = handoverControllable();
        if (grid || !observing) {
          // Durable list refreshes omit ephemeral awaitingInput; keep the live watch state while running.
          const merged =
            observing &&
            agentOwned() &&
            terminalRunning(value) &&
            value.result.awaitingInput === undefined &&
            prev.result.awaitingInput !== undefined
              ? { ...value, result: { ...value.result, awaitingInput: prev.result.awaitingInput } }
              : value;
          entry.set(merged);
        }
        const nowControllable = handoverControllable();
        if (startingNow && value.result.status === 'running') acquireRequested();
        else if (!wasControllable && nowControllable) {
          focusRequested.set(true);
          acquireRequested();
        } else if (wasControllable && !nowControllable) {
          resetControl();
        }
        if (!terminalRunning(value)) {
          resetControl();
          if (state() === 'unavailable') snapshot();
        }
      }
    },
    activate() {
      if (!alive || active()) return;
      active.set(true);
      if (!grid || agentOwned()) observe();
      follow();
      acquireRequested();
    },
    suspend,
    data,
    action,
    resize(value: TerminalSize) {
      if (value.cols === size.cols && value.rows === size.rows) return;
      size = value;
      if (!lease) return;
      if (!lease.queue.resize(value)) overflow();
      else if (lease.held) void pump();
    },
    takeControl() {
      void acquire();
    },
    release,
    retry() {
      if (alive && active()) {
        if (state() === 'failed') {
          stop(reading);
          reading = null;
          stop(retained);
          retained = null;
          grid?.reset(DEFAULT_SIZE);
          invalidate();
          after = 0;
          state.set('idle');
          if (!grid && !observing) observe();
          follow();
        } else {
          error.set('');
          if (handoverControllable()) {
            refusal.set(null);
            focusRequested.set(true);
            if (acquirable()) void acquire();
          }
        }
      }
    },
    async stop() {
      if (
        !alive ||
        !active() ||
        !hooks.admitted() ||
        !agentOwned() ||
        !local() ||
        !terminalRunning(entry()) ||
        stopping()
      )
        return;
      stopping.set(true);
      try {
        const { resource } = completed(await hooks.mutate(scope, 'stop', target));
        entry.set(confirmedExit(target, initial, resource));
        release();
      } catch (reason) {
        if (alive) {
          error.set(reason);
          release();
        }
      } finally {
        if (alive) stopping.set(false);
      }
    },
    dispose() {
      if (!alive) return;
      alive = false;
      present();
      suspend();
      hooks.removed();
    },
  };
  return model;
}

export type TerminalModel = ReturnType<typeof createTerminal>;
export type TerminalsModel = ReturnType<typeof createTerminals>;
