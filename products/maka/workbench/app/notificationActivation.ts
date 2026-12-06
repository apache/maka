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

import type { AgentSessionKind } from '../../../../packages/plugin-sdk/src/index.js';

export const NOTIFICATION_FOCUS_TIMEOUT_MS = 300;

export type KnownSessionSummary = {
  readonly id: string;
  readonly kind: AgentSessionKind;
  readonly title?: string | null;
};

export type KnownSessionSources = {
  readonly catalogs: readonly (readonly KnownSessionSummary[] | null | undefined)[];
  readonly botSessionId?: string | null;
  readonly botHead?: { readonly sessionId?: string | null; readonly isBot?: boolean } | null;
  readonly openSessionId?: string | null;
};

export function findKnownSession(
  sessionId: string,
  catalogs: readonly (readonly KnownSessionSummary[] | null | undefined)[],
): KnownSessionSummary | null {
  for (const catalog of catalogs) {
    if (!catalog) continue;
    for (const session of catalog) {
      if (session.id === sessionId) return session;
    }
  }
  return null;
}

export function isKnownBotSession(
  sessionId: string,
  botSessionId?: string | null,
  botHead?: { readonly sessionId?: string | null; readonly isBot?: boolean } | null,
): boolean {
  return (
    Boolean(botSessionId && sessionId === botSessionId) ||
    Boolean(botHead?.isBot && botHead.sessionId && botHead.sessionId === sessionId)
  );
}

/** Resolves a session's display title from local metadata, prioritizing Bot over untitled fallback. */
export function resolveKnownSessionTitle(
  sessionId: string,
  sources: Omit<KnownSessionSources, 'openSessionId'>,
  labels: { readonly botTitle: string; readonly untitledTitle: string },
): string | null {
  const known = findKnownSession(sessionId, sources.catalogs);
  if (known?.title) return known.title;
  if (isKnownBotSession(sessionId, sources.botSessionId, sources.botHead)) {
    return labels.botTitle;
  }
  return known ? labels.untitledTitle : null;
}

/** Resolves a session's kind from local metadata when available, avoiding an observe RPC. */
export function resolveKnownSessionKind(
  sessionId: string,
  sources: KnownSessionSources,
): AgentSessionKind | null {
  const known = findKnownSession(sessionId, sources.catalogs);
  if (known) return known.kind;
  if (isKnownBotSession(sessionId, sources.botSessionId, sources.botHead)) return 'agent';
  if (sources.openSessionId === sessionId) return 'agent';
  return null;
}

/**
 * Resolves the window title for the conversation surface without flashing back to the app name
 * while switching between conversations whose metadata is already known locally.
 */
export function resolveSessionWindowTitle(options: {
  automationsOpen: boolean;
  automationsTitle: string;
  selectedSessionId: string | null;
  activeHandle: { readonly sessionId: string; title(): string | null } | null;
  knownTitle(sessionId: string): string | null;
}): string | null {
  if (options.automationsOpen) return options.automationsTitle;
  const id = options.selectedSessionId;
  if (id === null) return null;
  if (options.activeHandle?.sessionId === id) {
    const liveTitle = options.activeHandle.title();
    if (liveTitle !== null) return liveTitle;
  }
  return options.knownTitle(id);
}

/**
 * Coordinates desktop notification clicks so session navigation commits before focusing the main
 * window, while guaranteeing focus via a bounded timeout/finally and suppressing stale clicks.
 */
export function createNotificationPressCoordinator(options: {
  open(sessionId: string): Promise<unknown> | void;
  focus(): void;
  timeoutMs?: number;
}) {
  const timeoutMs = options.timeoutMs ?? NOTIFICATION_FOCUS_TIMEOUT_MS;
  let generation = 0;
  let disposed = false;
  let activeTimer: ReturnType<typeof setTimeout> | undefined;

  const clearActiveTimer = () => {
    if (activeTimer === undefined) return;
    clearTimeout(activeTimer);
    activeTimer = undefined;
  };

  return {
    press(id: string): Promise<void> {
      if (disposed) return Promise.resolve();
      const current = ++generation;
      clearActiveTimer();
      let focused = false;
      const focusOnce = () => {
        if (focused || disposed || generation !== current) return;
        focused = true;
        clearActiveTimer();
        options.focus();
      };

      let opening: Promise<unknown>;
      try {
        opening = Promise.resolve(options.open(id));
      } catch {
        focusOnce();
        return Promise.resolve();
      }

      if (disposed || generation !== current) {
        void opening.catch(() => {});
        return Promise.resolve();
      }

      if (timeoutMs > 0) {
        activeTimer = setTimeout(focusOnce, timeoutMs);
      }

      return opening
        .catch(() => {})
        .finally(() => {
          focusOnce();
        });
    },
    dispose() {
      disposed = true;
      generation++;
      clearActiveTimer();
    },
  };
}

/**
 * Latest-wins notification open queue for the conversation surface: opens immediately when the
 * shell is ready, queues behind reloads, resolves immediately if an unsaved-changes dialog needs
 * window focus, and ignores superseded clicks.
 */
export function createNotificationOpenController<Surface>(options: {
  isAlive(): boolean;
  readySurface(): Surface | null;
  withLeaveGuard(after: () => void): boolean;
  openSession(surface: Surface, sessionId: string): Promise<boolean>;
  onOpened(sessionId: string): void;
  onError(reason: unknown): void;
  onPendingChange?(pending: boolean): void;
}) {
  type PendingRequest = {
    id: string;
    request: number;
    resolve(opened: boolean): void;
  };

  let generation = 0;
  let pending: PendingRequest | null = null;

  const clearPending = (notify = true) => {
    if (!pending) return;
    const stale = pending;
    pending = null;
    if (notify) options.onPendingChange?.(false);
    stale.resolve(false);
  };

  const execute = (id: string, surface: Surface, request: number): Promise<boolean> => {
    let opening: Promise<boolean> | null = null;
    let immediate = false;
    try {
      immediate = options.withLeaveGuard(() => {
        if (!options.isAlive() || request !== generation) return;
        let promise: Promise<boolean>;
        try {
          promise = options.openSession(surface, id);
        } catch (reason) {
          if (options.isAlive() && request === generation) options.onError(reason);
          opening = Promise.resolve(false);
          return;
        }
        opening = promise
          .then((opened) => {
            if (opened && options.isAlive() && request === generation) {
              options.onOpened(id);
              return true;
            }
            return false;
          })
          .catch((reason) => {
            if (options.isAlive() && request === generation) {
              options.onError(reason);
            }
            return false;
          });
      });
    } catch (reason) {
      if (options.isAlive() && request === generation) options.onError(reason);
      return Promise.resolve(false);
    }
    return immediate && opening ? opening : Promise.resolve(false);
  };

  return {
    open(id: string): Promise<boolean> {
      const request = ++generation;
      if (!options.isAlive()) {
        clearPending(true);
        return Promise.resolve(false);
      }
      const surface = options.readySurface();
      if (surface !== null) {
        clearPending(true);
        return execute(id, surface, request);
      }
      const hadPending = pending !== null;
      clearPending(false);
      return new Promise<boolean>((resolve) => {
        pending = { id, request, resolve };
        if (!hadPending) options.onPendingChange?.(true);
      });
    },
    flush(): void {
      if (!pending) return;
      const surface = options.readySurface();
      if (surface === null) return;
      const current = pending;
      pending = null;
      options.onPendingChange?.(false);
      if (!options.isAlive() || current.request !== generation) {
        current.resolve(false);
        return;
      }
      void execute(current.id, surface, current.request).then(current.resolve);
    },
    dispose(): void {
      generation++;
      clearPending();
    },
  };
}
