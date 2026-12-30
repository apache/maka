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

import { cleanup, effect, Notifications, untracked } from 'nsh';
import { encodeNotificationTarget, parseNotificationTarget } from './notificationActivation';
import { collapseNotificationPreview, formatNotificationPreview } from './notificationPreview';
import type { Output } from './host';
import type { BrowserSession } from './browsing';
import { ownTitleBar } from './chrome';
import { tr } from './locale';
import { sessionStatusCaption } from './sessionStatus';

import {
  collectUnread as collectUnreadCore,
  filterNotificationSessions,
  isBakaFamilySession,
  runWithConcurrency,
  type UnreadSummary as GenericUnreadSummary,
} from './unread';
export { filterNotificationSessions, isBakaFamilySession, runWithConcurrency };

export type BakaHead = Pick<
  Output<'agent', 'watchBakaOutbox'>,
  | 'sessionId'
  | 'activeSessionId'
  | 'through'
  | 'readThrough'
  | 'preview'
  | 'enabled'
  | 'isBaka'
  | 'openChoices'
>;
export type UnreadSummary = GenericUnreadSummary<BrowserSession>;
export const collectUnread = collectUnreadCore;
export type SessionDetail = Extract<Output<'agent', 'sessionRead'>, { session: unknown }>;
type InteractionRecord = NonNullable<SessionDetail['pendingInteractions']>[number];

type ReadyNotice = { kind: 'ready'; title: string; body: string };
type SessionNotice =
  | { kind: 'waiting' }
  | { kind: 'idle'; terminal?: BrowserSession['lastRunTerminal']; fallback?: BrowserSession };
type Notice = ReadyNotice | SessionNotice;

const READ_TIMEOUT_MS = 2000;

function previewText(raw: string | null | undefined): string | null {
  return formatNotificationPreview(raw);
}

function technicalText(raw: string | null | undefined): string | null {
  return collapseNotificationPreview(raw);
}

// sessionRead falls back to serde_json::to_string(failure) only if no human diagnostic exists.
function isRawJsonObject(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed.startsWith('{') || !trimmed.endsWith('}')) return false;
  try {
    const parsed = JSON.parse(trimmed);
    return parsed !== null && typeof parsed === 'object' && !Array.isArray(parsed);
  } catch {
    return false;
  }
}

function sessionTitle(
  session: Pick<BrowserSession, 'title' | 'parentTitle' | 'branch'>,
  byId: ReadonlyMap<string, BrowserSession> | null,
): string {
  const base = session.title || tr('Untitled conversation');
  const parent =
    session.parentTitle?.trim() ||
    (session.branch?.side ? byId?.get(session.branch.sessionId)?.title?.trim() : undefined);
  return parent ? `${parent} › ${base}` : base;
}

function labeled(label: string, detail: string | null): string {
  return detail ? `${label}: ${detail}` : label;
}

function waitingBody(record: InteractionRecord): string {
  const req = record.request;
  switch (req.kind) {
    case 'question':
      return previewText(req.questions[0]?.question) ?? sessionStatusCaption.waiting;
    case 'permissions':
      return labeled(
        tr('Awaiting permission'),
        technicalText(req.request.command?.command) ?? previewText(req.request.reason),
      );
    case 'service_approval':
      return labeled(
        tr('Waiting for approval'),
        technicalText(req.toolName) ?? technicalText(`${req.service}.${req.method}`),
      );
    case 'session_approval':
    case 'client_capability':
      return tr('Waiting for approval');
    case 'form':
      return labeled(tr('Awaiting form'), previewText(req.message));
    case 'system_permission': {
      const labels: Record<string, string> = {
        accessibility: tr('Accessibility'),
        screen_recording: tr('Screen & System Audio Recording'),
      };
      const grants = req.grants.map((grant) => labels[grant] ?? grant).join(', ');
      return labeled(
        tr('Awaiting permission'),
        technicalText(grants) ?? technicalText(req.application),
      );
    }
    default:
      return sessionStatusCaption.waiting;
  }
}

function formatNotice(
  notice: SessionNotice,
  title: string,
  detail: SessionDetail | null,
  room = false,
): { title: string; body: string } | null {
  if (!detail) {
    if (notice.kind === 'waiting') {
      return { title, body: sessionStatusCaption.waiting };
    }
    if (notice.terminal === 'cancelled') return null;
    if (notice.terminal === 'failed') {
      return { title: `${title} · ${tr('Failed')}`, body: tr('Delivery failed') };
    }
    if (room) return { title, body: tr('New messages available') };
    return { title, body: tr('Turn finished') };
  }
  if (detail.session?.archived) return null;
  if (notice.kind === 'waiting') {
    const pending = detail.pendingInteractions?.find((entry) => entry.outcome === null);
    if (!pending) return null;
    return { title, body: waitingBody(pending) };
  }
  if (room || detail.session?.kind === 'room') {
    return { title, body: tr('New messages available') };
  }
  const state = detail.run?.state ?? notice.terminal;
  if (state && state !== 'completed' && state !== 'failed') return null;
  if (state === 'failed') {
    const reason =
      detail.run?.error && !isRawJsonObject(detail.run.error)
        ? technicalText(detail.run.error)
        : null;
    return { title: `${title} · ${tr('Failed')}`, body: reason ?? tr('Delivery failed') };
  }
  return {
    title,
    body: previewText(detail.run?.replyPreview) ?? tr('Turn finished'),
  };
}

export function watchNotificationPress(open: (rootId: string, sessionId: string) => void) {
  cleanup(
    Notifications.on('press', ({ id }) => {
      const target = parseNotificationTarget(id);
      if (!target) {
        console.warn('Invalid notification target');
        return;
      }
      open(target.rootId, target.sessionId);
    }),
  );
}

export function watchNotifications(props: {
  sessions(): readonly BrowserSession[] | null;
  baka(): BakaHead | null;
  viewing(sessionId: string): boolean;
  rootId: string;
  readSession(sessionId: string): Promise<SessionDetail | null>;
}) {
  if (!ownTitleBar) return;
  let seen: Map<string, BrowserSession> | null = null;
  let connected = false;
  let lastBaka: BakaHead | null = null;
  let pending = new Map<string, Notice>();
  const inFlight = new Map<string, { kind: 'idle' | 'waiting'; cancel(): void }>();
  let badge: number | undefined;
  let checking = false;

  function cancelInFlight() {
    for (const entry of inFlight.values()) entry.cancel();
  }

  cleanup(() => {
    pending.clear();
    cancelInFlight();
  });

  function show(sessionId: string, title: string, body: string) {
    const id = encodeNotificationTarget(props.rootId, sessionId);
    void Notifications.show({ id, title, body, silent: false }).catch((reason) =>
      console.warn('Could not show notification:', reason),
    );
  }

  function resolveAndShow(id: string, notice: SessionNotice, fallback?: BrowserSession) {
    inFlight.get(id)?.cancel();
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let settleTimeout: ((value: null) => void) | undefined;
    const cancel = () => {
      if (cancelled) return;
      cancelled = true;
      clearTimeout(timer);
      inFlight.delete(id);
      settleTimeout?.(null);
    };
    inFlight.set(id, { kind: notice.kind, cancel });

    const timeout = new Promise<null>((resolve) => {
      settleTimeout = resolve;
      timer = setTimeout(() => resolve(null), READ_TIMEOUT_MS);
    });
    void Promise.race([props.readSession(id).catch(() => null), timeout]).then((detail) => {
      if (cancelled) return;
      cancel();
      if (props.viewing(id)) return;
      const current = seen?.get(id);
      if (current) {
        if (
          current.archived ||
          current.muted ||
          (current.kind !== 'room' && current.activity !== notice.kind)
        )
          return;
        const formatted = formatNotice(
          notice,
          sessionTitle(current, seen),
          detail,
          current.kind === 'room',
        );
        if (formatted) show(id, formatted.title, formatted.body);
        return;
      }
      // A working session that finished without unread exits active_or_unread: confirm via detail.
      if (notice.kind !== 'idle' || !fallback || !detail) return;
      if (detail.session?.archived || detail.session?.activity === 'working') return;
      const formatted = formatNotice(
        notice,
        sessionTitle(fallback, seen),
        detail,
        fallback.kind === 'room',
      );
      if (formatted) show(id, formatted.title, formatted.body);
    });
  }

  async function deliver() {
    checking = true;
    try {
      if ((await Notifications.permission()) !== 'granted') return;
      for (const [id, notice] of pending) {
        if (props.viewing(id) || seen?.get(id)?.muted) continue;
        if (notice.kind === 'ready') show(id, notice.title, notice.body);
        else resolveAndShow(id, notice, notice.kind === 'idle' ? notice.fallback : undefined);
      }
    } catch (reason) {
      console.warn('Could not check notification permission:', reason);
    } finally {
      pending.clear();
      checking = false;
    }
  }

  effect(() => {
    const head = props.baka();
    if (!head) {
      pending.clear();
      cancelInFlight();
      seen = null;
      connected = false;
      return;
    }
    const rawSessions = props.sessions();
    const sessions = rawSessions
      ? filterNotificationSessions(rawSessions, head.sessionId ?? null)
      : null;
    const previous = seen;
    const queued = pending;
    seen = sessions ? new Map(sessions.map((row) => [row.id, row])) : null;
    pending = new Map();
    if (!sessions) cancelInFlight();
    for (const session of sessions ?? []) {
      const { id, activity, hasUnread, tailMessageId, unreadCount, kind } = session;
      if (id === head.sessionId || session.archived || session.muted) continue;
      const priorRow = previous?.get(id);
      const before = priorRow && !priorRow.archived ? priorRow : undefined;
      if (props.viewing(id)) continue;
      if (activity === 'waiting' && previous && (!before || before.activity !== activity)) {
        pending.set(id, { kind: 'waiting' });
      } else if (
        kind === 'room' &&
        previous &&
        hasUnread &&
        (unreadCount ?? 0) > (before?.unreadCount ?? 0)
      ) {
        if (session.lastRunTerminal !== 'cancelled') {
          pending.set(id, { kind: 'idle', terminal: session.lastRunTerminal });
        }
      } else if (
        kind !== 'room' &&
        activity === 'idle' &&
        previous &&
        (before?.activity === 'working' ||
          (hasUnread && tailMessageId && tailMessageId !== before?.tailMessageId))
      ) {
        if (session.lastRunTerminal !== 'cancelled') {
          pending.set(id, { kind: 'idle', terminal: session.lastRunTerminal });
        }
      } else if (
        (before === undefined || before.activity === activity || kind === 'room') &&
        queued.has(id) &&
        (queued.get(id)!.kind === 'waiting' ||
          (session.lastRunTerminal !== 'cancelled' && !(before?.hasUnread && !hasUnread)))
      ) {
        pending.set(id, queued.get(id)!);
      }
    }

    if (seen && previous) {
      for (const [id, before] of previous) {
        if (
          before.activity !== 'working' ||
          before.archived ||
          before.muted ||
          seen.has(id) ||
          id === head.sessionId ||
          props.viewing(id)
        ) {
          continue;
        }
        pending.set(id, { kind: 'idle', fallback: before });
      }
    }

    if (seen) {
      for (const [id, entry] of inFlight) {
        const current = seen.get(id);
        const before = previous?.get(id);
        const markedRead = entry.kind === 'idle' && before?.hasUnread && !current?.hasUnread;
        if (
          !current ||
          current.archived ||
          current.muted ||
          id === head.sessionId ||
          props.viewing(id) ||
          pending.has(id) ||
          (current.kind !== 'room' && current.activity !== entry.kind) ||
          (entry.kind === 'idle' && current.lastRunTerminal === 'cancelled') ||
          markedRead
        ) {
          entry.cancel();
        }
      }
    }

    const prior = lastBaka && lastBaka.sessionId === head.sessionId ? lastBaka : null;
    const through = Math.max(prior?.through ?? 0, head.through);
    const readThrough = Math.max(prior?.readThrough ?? 0, head.readThrough);
    const bakaState = { ...head, through, readThrough };
    const { count: unread } = collectUnread(rawSessions, bakaState);
    if (head.isBaka && head.sessionId && through > readThrough) {
      if (head.enabled && !props.viewing(head.sessionId)) {
        if (connected && head.through > (prior?.through ?? 0)) {
          pending.set(head.sessionId, {
            kind: 'ready',
            title: tr('Baka'),
            body: previewText(head.preview) ?? tr('Turn finished'),
          });
        } else if (queued.has(head.sessionId)) {
          pending.set(head.sessionId, queued.get(head.sessionId)!);
        }
      }
    }
    connected = true;
    lastBaka = bakaState;
    if (sessions && badge !== unread) {
      badge = unread;
      void Notifications.setBadge(unread).catch((reason) =>
        console.warn('Could not set badge:', reason),
      );
    }
    if (pending.size && !checking) untracked(() => void deliver());
  });
}
