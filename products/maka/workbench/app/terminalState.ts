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

import { controlQueue } from './terminalInput';
import { createPendingRecovery } from './pendingRecovery';
import { ActionPending, errorText, isObservationCancelled, renderText, UiError } from './text';
import { cleanup, effect, platform, signal, untracked, type Signal } from 'nsh';
import { TerminalGrid } from 'maka/host';
import { terminalMutation, pendingTerminals, recoverTerminal, abandonTerminal } from './host';
import type { Host, ScopedHost } from './host';
import { tr } from './locale';
import type {
  ClientOperation,
  OperationReply,
  RawAction,
  ResourceUpdate,
  TerminalSize,
  TerminalPage,
  TerminalControlReceipt,
} from '../../../../packages/plugin-sdk/src/index.js';

type Stream<T> = { next(): Promise<T | null>; close(): Promise<void> };
type Watch<T> = { closed: boolean; stream: Stream<T> | null };
type TerminalRow = { value: Signal<ResourceUpdate> };
type TerminalTarget = { sessionId: string; ref: string };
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

export function createTerminals(
  host: Host,
  options: {
    sessionId(): string | null;
    sessions(): readonly string[];
    observe?(): boolean;
    active(): 'terminals' | 'agent-terminals' | null;
    empty(sessionId: string): void;
    report(reason: unknown): void;
  },
) {
  const observe = () => (options.observe ? options.observe() : options.active() !== null);
  let initialSize: TerminalSize = DEFAULT_SIZE;
  const setInitialSize = (size: TerminalSize) => {
    if (size.cols >= 2 && size.rows >= 1) initialSize = size;
  };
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
  const startedSizes = new Map<string, TerminalSize>();
  let scope: ScopedHost | null = null;
  let alive = true;
  type ListWatch = Watch<unknown> & { dismissed: Set<string> };
  let watch: ListWatch | null = null;
  const owns = (session: string) =>
    alive && options.sessionId() === session && scope?.sessionId === session;
  const refreshPending = async (session: string, owner: ScopedHost) => {
    const originals = await pendingTerminals(owner);
    if (owns(session) && scope === owner) {
      pending.set(originals);
      known.set(true);
    }
  };
  const mutate = async <M extends 'start' | 'stop' | 'control' | 'release'>(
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
    next: number;
    selected: string | null;
    numbers: Map<string, number>;
    closing: Map<string, Promise<boolean>>;
    all: boolean;
    launch: Promise<void> | null;
  };
  const inventories = new Map<string, Inventory>();
  const inventory = (session: string) => {
    let value = inventories.get(session);
    if (!value) {
      value = {
        next: 1,
        selected: null,
        numbers: new Map(),
        closing: new Map(),
        all: false,
        launch: null,
      };
      inventories.set(session, value);
    }
    return value;
  };
  const shells = signal<Shell[]>([]);
  const selectedShellRef = signal<string | null>(null);
  const agent = signal<TerminalModel | null>(null);
  const selected = signal<TerminalModel | null>(null);
  const closing = signal<ReadonlySet<string>>(new Set());
  const closingAll = signal(false);
  const changed = (list: Inventory) => {
    if (alive && scope && inventories.get(scope.sessionId) === list) {
      closing.set(new Set(list.closing.keys()));
      closingAll.set(list.all);
      starting.set(Boolean(list.launch));
    }
  };
  effect(() => {
    const ids = new Set(options.sessions());
    for (const id of inventories.keys()) if (!ids.has(id)) inventories.delete(id);
  });
  const personal = (entry: ResourceUpdate) =>
    entry.initiator === 'user' && entry.ownership.kind === 'local' && entry.result.mode === 'pty';
  const choose = (ref: string | null) => {
    if (!scope) return;
    inventory(scope.sessionId).selected = ref;
    selectedShellRef.set(ref);
  };
  const admitShell = (list: Inventory, entry: ResourceUpdate) => {
    const ref = entry.result.ref;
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
  const accept = (resources: ResourceUpdate[], launched = false) => {
    if (!scope) return;
    const list = inventory(scope.sessionId);
    const previous = new Map(
      launched ? [] : entries().map((row) => [row.value().result.ref, row] as const),
    );
    const users = new Map(shells().map((row) => [row.value().result.ref, row]));
    const agents: TerminalRow[] = [];
    for (const entry of resources.sort(
      (a, b) => a.result.startedAt - b.result.startedAt || a.result.ref.localeCompare(b.result.ref),
    )) {
      if (entry.sessionId !== scope.sessionId || entry.result.kind !== 'shell_run') continue;
      const ref = entry.result.ref;
      if (personal(entry)) {
        const number = admitShell(list, entry);
        if (!number) continue;
        const row = users.get(ref);
        if (!row) users.set(ref, { value: signal(entry), number });
        else if (row.value().result.revision <= entry.result.revision) row.value.set(entry);
      } else if (entry.initiator === 'agent') {
        const row = previous.get(ref) ?? { value: signal(entry) };
        row.value.set(entry);
        agents.push(row);
      }
      models.get(ref)?.update(entry);
    }
    if (!launched) entries.set(agents);
    const next = Array.from(users.values()).sort((a, b) => a.number - b.number);
    shells.set(next);
    if (!list.selected || !users.has(list.selected))
      choose(next.at(-1)?.value().result.ref ?? null);
    else selectedShellRef.set(list.selected);
  };
  const pages = async (sessionId: string, page: TerminalPage, current: () => boolean) => {
    const resources = [...page.resources];
    for (let offset = page.nextOffset ?? null; offset !== null && current(); ) {
      const more = completed(await host.query('terminal', 'list', { sessionId, offset }));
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
            const opened = await host.subscribe('terminal', 'watchList', {
              sessionId: session,
              offset: 0,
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
                const resources = await pages(session, completed(outcome), current);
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
      const startedSize = startedSizes.get(ref);
      if (startedSize) startedSizes.delete(ref);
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
          removed: () => models.delete(ref),
        },
        startedSize,
      );
      models.set(ref, model);
    }
    return model;
  };
  const open = (entry: ResourceUpdate) => {
    if (!scope || !owns(entry.sessionId)) return;
    if (entry.initiator === 'agent') {
      if (agent()?.target.ref !== entry.result.ref) {
        agent()?.dispose();
        agent.set(modelFor(entry));
      }
    } else if (personal(entry) && shells().some((s) => s.value().result.ref === entry.result.ref)) {
      choose(entry.result.ref);
      if (selected()?.target.ref === entry.result.ref) selected()?.focusRequested.set(true);
    }
  };
  const clearAgent = () => {
    agent()?.dispose();
    agent.set(null);
  };
  const syncSession = (sessionId: string | null) => {
    if (sessionId === (scope?.sessionId ?? null)) return;
    wantShell.set(false);
    stopList();
    for (const model of [...models.values()]) model.dispose();
    models.clear();
    startedSizes.clear();
    agent.set(null);
    selected.set(null);
    selectedShellRef.set(null);
    shells.set([]);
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
    untracked(() => syncSession(session));
  });
  effect(() => {
    const section = options.active();
    const ref = selectedShellRef();
    const row =
      section === 'terminals' && !closingAll()
        ? shells().find((row) => row.value().result.ref === ref)
        : null;
    const command = section === 'agent-terminals' ? agent() : null;
    untracked(() => {
      const current = row ? modelFor(row.value()) : command;
      if (selected() === current) return;
      selected()?.suspend();
      selected.set(current);
      if (current) {
        if (row) current.focusRequested.set(true);
        current.activate();
      }
    });
  });
  effect(() => {
    const selected = options.sessionId();
    const observing = observe();
    untracked(() => {
      if (selected && selected === scope?.sessionId && observing) {
        if (!watch) follow(selected);
      } else stopList();
    });
  });
  const refresh = () => {
    const owner = scope;
    if (!owner || !owns(owner.sessionId)) return;
    const selected = owner.sessionId;
    if (nativeTerminal) {
      void refreshPending(selected, owner).catch((reason) => {
        if (owns(selected) && scope === owner) error.set(reason);
      });
    }
    if (observe()) follow(selected);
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
  const start = () => {
    const owner = scope;
    if (!owner || !owns(owner.sessionId) || !known() || pending().length) return;
    const sessionId = owner.sessionId;
    const list = inventory(sessionId);
    if (list.launch || list.all) return;
    wantShell.set(false);
    error.set('');
    list.launch = (async () => {
      try {
        const launchSize = initialSize;
        const entry = completed(await mutate(owner, 'start', { sessionId, size: launchSize }));
        if (!owns(sessionId) || scope !== owner) return;
        if (entry.sessionId !== sessionId || !personal(entry))
          throw new UiError('Invalid terminal receipt.');
        if (!list.numbers.has(entry.result.ref)) list.numbers.set(entry.result.ref, list.next++);
        startedSizes.set(entry.result.ref, launchSize);
        accept([entry], true);
        if (!list.all) open(entry);
      } catch (reason) {
        if (scope === owner) error.set(reason);
      } finally {
        list.launch = null;
        changed(list);
      }
    })();
    changed(list);
    return list.launch;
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
    if (target.ref === selectedShellRef()) {
      choose((next[index] ?? next[index - 1])?.value().result.ref ?? null);
    }
    shells.set(next);
    models.get(target.ref)?.dispose();
    if (!next.length && !list.all && !list.launch) options.empty(target.sessionId);
  };
  const closeOne = (owner: ScopedHost, list: Inventory, entry: ResourceUpdate) => {
    const target = { sessionId: owner.sessionId, ref: entry.result.ref };
    const pendingClose = list.closing.get(target.ref);
    if (pendingClose) return pendingClose;
    const done = Promise.resolve().then(async () => {
      try {
        // watchList can publish the new PTY before its start receipt arrives.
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
  const closeAll = async (sessionId: string) => {
    const owner = scope;
    if (!owner || !owns(sessionId)) return;
    const list = inventory(sessionId);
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
      const first = completed(await host.query('terminal', 'list', { sessionId, offset: 0 }));
      const resources = await pages(sessionId, first, () => true);
      if (!resources) throw new UiError('Could not load terminals. Refresh to try again.');
      if (scope === owner) accept(resources);
      const targets =
        scope === owner
          ? shells().map((row) => row.value())
          : resources.filter(
              (entry) =>
                entry.sessionId === sessionId &&
                personal(entry) &&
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
      if (owns(target.sessionId) && scope === owner && options.active()) follow(target.sessionId);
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
    blocked: () =>
      !nativeTerminal || starting() || closingAll() || recovering() || !options.active(),
    recover: async () => {
      const owner = scope;
      if (!owner) return;
      const selected = owner.sessionId;
      await refreshPending(selected, owner);
      if (!owns(selected) || scope !== owner) return;
      for (const original of pending())
        await recover({ sessionId: selected, id: original.id, abandon: false });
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
    selected,
    selectedShellRef,
    closing,
    closingAll,
    closeAll,
    closeShell,
    clearAgent,
    syncSession,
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
    removed(): void;
  },
  preferredSize?: TerminalSize,
) {
  const entry = signal(initial);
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
  const control = signal<'none' | 'acquiring' | 'held' | 'refused'>('none');
  const stopping = signal(false);
  const startSize = preferredSize ?? DEFAULT_SIZE;
  const grid = nativeTerminal && initial.result.mode === 'pty' ? new TerminalGrid(startSize) : null;
  const target = { sessionId: initial.sessionId, ref: initial.result.ref };
  let alive = true;
  let active = false;
  let after = 0;
  let reading: Watch<unknown> | null = null;
  let observing: Watch<unknown> | null = null;
  let retained: Watch<unknown> | null = null;
  let lease:
    | (Watch<unknown> & {
        id: string | null;
        next: number;
        held: boolean;
        queue: ReturnType<typeof controlQueue>;
      })
    | null = null;
  let size: TerminalSize = startSize;
  let reportedSize: TerminalSize | null = preferredSize ?? null;
  let sending = false;
  const local = () => entry().ownership.kind === 'local';
  const agentOwned = () => initial.initiator === 'agent';
  const acquirable = () =>
    alive &&
    active &&
    !stopping() &&
    !agentOwned() &&
    hooks.admitted() &&
    local() &&
    terminalRunning(entry()) &&
    entry().result.mode === 'pty';
  const controllable = () => acquirable() && state() === 'live';
  const release = () => {
    const previous = lease;
    lease = null;
    if (!previous) return;
    control.set('none');
    previous.closed = true;
    // Closing acquire itself revokes its native controller, including if release fails.
    void (async () => {
      try {
        if (previous.held && previous.id)
          completed(await hooks.mutate(scope, 'release', { target, controllerId: previous.id }));
      } catch (reason) {
        if (alive && !lease) error.set(reason);
        else console.warn('Could not release terminal control:', reason);
      } finally {
        stop(previous);
      }
    })();
  };
  const fail = (reason: unknown) => {
    if (!alive || !active) return;
    error.set(reason);
    state.set('failed');
    release();
  };
  const snapshot = () => {
    if (!alive || !active || terminalRunning(entry()) || retained) return;
    const run: Watch<unknown> = { closed: false, stream: null };
    retained = run;
    grid?.discardDisplay();
    void (async () => {
      try {
        const opened = await host.subscribe('terminal', 'readDisplay', target);
        if (!alive || !active || retained !== run) {
          await opened.close();
          return;
        }
        run.stream = opened;
        let installed = false;
        for (;;) {
          const value = await opened.next();
          if (!alive || !active || run.closed || retained !== run) return;
          if (!value) break;
          installed = grid!.displayPart(completed(value)) || installed;
        }
        await opened.close();
        run.stream = null;
        if (!alive || !active || run.closed || retained !== run) return;
        if (!installed) throw new UiError('The retained terminal display did not complete.');
        invalidate();
        state.set('closed');
      } catch (reason) {
        if (!run.closed && alive && active) {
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
        while (alive && active && !run.closed && observing === run) {
          let opened: Awaited<ReturnType<typeof host.subscribe<'terminal', 'watch'>>> | null = null;
          let retry = false;
          try {
            opened = await host.subscribe('terminal', 'watch', target);
            if (!alive || !active || run.closed || observing !== run) return;
            run.stream = opened;
            for (;;) {
              const value = await opened.next();
              if (!alive || !active || run.closed || observing !== run) return;
              if (!value) {
                if (reconnects < 5) {
                  retry = true;
                  break;
                }
                throw new UiError('The Host closed the terminal resource observation.');
              }
              reconnects = 0;
              entry.set(completed(value));
              if (state() === 'unavailable' && !terminalRunning(entry())) snapshot();
            }
          } catch (reason) {
            if (run.closed || !alive || !active || observing !== run) return;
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
        if (observing === run) observing = null;
      }
    })();
  };
  const follow = () => {
    if (!alive || !active || reading) return;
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
        while (alive && active && !run.closed && reading === run) {
          let opened: Awaited<ReturnType<typeof host.subscribe<'terminal', 'watchOutput'>>> | null =
            null;
          let retry = false;
          try {
            opened = await host.subscribe('terminal', 'watchOutput', { target, after });
            if (!alive || !active || run.closed || reading !== run) return;
            run.stream = opened;
            for (;;) {
              const value = await opened.next();
              if (!alive || !active || run.closed || reading !== run) return;
              if (!value) {
                if (reconnects < 5) {
                  retry = true;
                  break;
                }
                throw new UiError('The Host closed output without an end marker.');
              }
              reconnects = 0;
              const event = completed(value);
              if ('size' in event && event.size) reportedSize = event.size;
              const applied = grid.apply(event) as { after: number; status: string };
              after = applied.after;
              invalidate();
              if (event.kind === 'unavailable') {
                state.set('unavailable');
                release();
                if (!observing) observe();
                snapshot();
                return;
              }
              state.set(event.kind === 'closed' ? 'closed' : 'live');
              if (event.kind === 'closed') {
                release();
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
      while (lease === owner && !owner.closed && controllable()) {
        const batch = owner.queue.take();
        if (!batch) break;
        const receipt: TerminalControlReceipt = completed(
          await hooks.mutate(scope, 'control', {
            controller: { target, controllerId: owner.id },
            sequence: owner.next,
            ...batch,
          }),
        );
        if (lease !== owner || owner.closed) return;
        if (receipt.controllerId !== owner.id || receipt.sequence !== owner.next)
          throw new UiError('Invalid terminal receipt.');
        owner.next++;
      }
    } catch (reason) {
      if (lease === owner && !owner.closed) {
        release();
        control.set('refused');
        error.set(reason);
      }
    } finally {
      sending = false;
      if (lease && lease !== owner && lease.held) void pump();
    }
  };
  const acquire = async () => {
    if (!acquirable() || lease) return;
    const owner = {
      closed: false,
      stream: null as Stream<unknown> | null,
      id: null as string | null,
      next: 1,
      held: false,
      queue: controlQueue(),
    };
    if (!reportedSize || size.cols !== reportedSize.cols || size.rows !== reportedSize.rows) {
      owner.queue.resize(size);
    }
    lease = owner;
    control.set('acquiring');
    error.set('');
    try {
      const opened = await host.subscribe('terminal', 'acquire', target);
      if (lease !== owner || owner.closed || !acquirable()) {
        await opened.close();
        return;
      }
      owner.stream = opened;
      for (;;) {
        const outcome = await opened.next();
        if (lease !== owner || owner.closed) return;
        if (!outcome) throw new UiError('Terminal input control was released by the Host.');
        const held = completed(outcome);
        if (!held.held || held.nextSequence == null)
          throw new UiError('Another controller owns this terminal.');
        owner.id = held.controllerId;
        owner.next = held.nextSequence;
        owner.held = true;
        control.set('held');
        void pump();
      }
    } catch (reason) {
      if (lease === owner && !owner.closed) {
        release();
        control.set('refused');
        error.set(reason);
      }
    } finally {
      stop(owner);
      if (lease === owner) {
        lease = null;
        control.set('none');
      }
    }
  };
  const overflow = () => {
    release();
    control.set('refused');
    error.set(new UiError('Terminal input queue is full. Reconnect to continue.'));
  };
  const data = (bytes: string) => {
    if (!bytes || !controllable() || control() === 'refused') return;
    if (!lease) void acquire();
    if (!lease) return;
    if (!lease.queue.addData(bytes)) overflow();
    else if (lease.held) void pump();
  };
  const action = (item: RawAction) => {
    if (!controllable() || control() === 'refused') return;
    if (!lease) {
      if (item.type === 'mouse' && item.event !== 'press') return;
      void acquire();
    }
    if (!lease) return;
    if (!lease.queue.addAction(item)) overflow();
    else if (lease.held) void pump();
  };
  const suspend = () => {
    active = false;
    focusRequested.set(false);
    if (state() === 'live' || state() === 'loading') state.set('idle');
    stop(reading);
    reading = null;
    stop(observing);
    observing = null;
    stop(retained);
    retained = null;
    grid?.discardDisplay();
    release();
  };
  const model = {
    target,
    entry,
    present,
    grid,
    state,
    error: () => renderText(errorText(error(), 'Could not control the terminal.')),
    control,
    stopping,
    running: () => terminalRunning(entry()),
    agentOwned,
    canStop: () => nativeTerminal && agentOwned() && local() && terminalRunning(entry()),
    focusRequested,
    controllable,
    update(value: ResourceUpdate) {
      if (alive && value.sessionId === target.sessionId && value.result.ref === target.ref) {
        if (value.result.revision < entry().result.revision) return;
        if (grid || !observing) entry.set(value);
        if (!terminalRunning(value)) release();
        if (state() === 'unavailable' && !terminalRunning(value)) snapshot();
      }
    },
    activate() {
      if (!alive || active) return;
      active = true;
      if (!grid) observe();
      follow();
      if (focusRequested() && acquirable()) void acquire();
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
      if (control() === 'refused') control.set('none');
      void acquire();
    },
    release,
    retry() {
      if (alive && active) {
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
          if (!agentOwned()) {
            control.set('none');
            focusRequested.set(true);
          }
        }
      }
    },
    async stop() {
      if (
        !alive ||
        !active ||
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
