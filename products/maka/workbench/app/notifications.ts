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
import { Window } from 'nsh/desktop';
import type { Output } from './host';
import type { BrowserSession } from './browsing';
import { ownTitleBar } from './chrome';
import { tr } from './locale';
import { sessionStatusCaption } from './sessionStatus';

export type BotHead = Pick<
  Output<'agent', 'watchBotOutbox'>,
  'sessionId' | 'through' | 'readThrough' | 'preview' | 'enabled' | 'isBot'
>;
export type SessionDetail = Output<'agent', 'sessionRead'>;
type SessionReadView = 'turns' | 'status_only';
type InteractionRecord = NonNullable<SessionDetail['pendingInteractions']>[number];

type ReadyNotice = { kind: 'ready'; title: string; body: string };
type SessionNotice = {
  kind: 'idle' | 'waiting';
  previousTailMessageId?: string | null;
};
type Notice = ReadyNotice | SessionNotice;

const MAX_PREVIEW_CHARS = 160;
const READ_TIMEOUT_MS = 2000;

function previewText(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const collapsed = raw.replace(/\s+/g, ' ').trim();
  if (!collapsed) return null;
  const chars = [...collapsed];
  if (chars.length <= MAX_PREVIEW_CHARS) return collapsed;
  return `${chars
    .slice(0, MAX_PREVIEW_CHARS - 1)
    .join('')
    .trimEnd()}…`;
}

// sessionRead's chunk_to_entry flattens URL source_citation chunks into role:'assistant'.
function isCitationOnly(raw: string): boolean {
  const collapsed = raw.replace(/\s+/g, ' ').trim();
  return /^(?:\[(?:(?!\]\().)*\]\(https?:\/\/\S+\)|https?:\/\/\S+)$/u.test(collapsed);
}

// sessionRead falls back to serde_json::to_string(failure) when no human diagnostic exists.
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
        previewText(req.request.command?.command) ?? previewText(req.request.reason),
      );
    case 'service_approval':
      return labeled(
        tr('Waiting for approval'),
        previewText(req.toolName) ?? previewText(`${req.service}.${req.method}`),
      );
    case 'session_approval':
    case 'client_capability':
      return tr('Waiting for approval');
    case 'form':
      return labeled(tr('Awaiting form'), previewText(req.message));
    case 'computer_app':
      return labeled(tr('Awaiting permission'), previewText(req.display.name));
    case 'system_permission': {
      const labels: Record<string, string> = {
        accessibility: tr('Accessibility'),
        screen_recording: tr('Screen & System Audio Recording'),
      };
      const grants = req.grants.map((grant) => labels[grant] ?? grant).join(', ');
      return labeled(
        tr('Awaiting permission'),
        previewText(grants) ?? previewText(req.application),
      );
    }
    default:
      return sessionStatusCaption.waiting;
  }
}

function latestTurnEntry(
  detail: SessionDetail,
  role: 'assistant' | 'failure',
  previousTailMessageId?: string | null,
): string | null {
  if (detail.transcript?.kind !== 'agent') return null;
  const items = detail.transcript.items;
  const latestTurnId = items.at(-1)?.turnId;
  for (let i = items.length - 1; i >= 0; i -= 1) {
    const item = items[i]!;
    if (latestTurnId && item.turnId && item.turnId !== latestTurnId) break;
    if (previousTailMessageId && item.messageId === previousTailMessageId) break;
    if (item.role === 'user' || item.role === 'compaction') break;
    if (item.role === role) {
      if (role === 'assistant' && isCitationOnly(item.text)) continue;
      if (item.offset) return null;
      const text = previewText(item.text);
      if (text) return text;
    }
  }
  return null;
}

function formatNotice(
  notice: SessionNotice,
  title: string,
  detail: SessionDetail | null,
): { title: string; body: string } | null {
  if (!detail) {
    return {
      title,
      body: notice.kind === 'waiting' ? sessionStatusCaption.waiting : tr('Turn finished'),
    };
  }
  if (detail.session?.archived) return null;
  if (notice.kind === 'waiting') {
    const pending = detail.pendingInteractions?.find((entry) => entry.outcome === null);
    if (!pending) return null;
    return { title, body: waitingBody(pending) };
  }
  const state = detail.run?.state;
  if (state && state !== 'completed' && state !== 'failed') return null;
  if (state === 'failed') {
    const runError =
      detail.run?.error && !isRawJsonObject(detail.run.error)
        ? previewText(detail.run.error)
        : null;
    const reason =
      latestTurnEntry(detail, 'failure', notice.previousTailMessageId) ??
      runError ??
      tr('Delivery failed');
    return { title: `${title} · ${tr('Failed')}`, body: reason };
  }
  return {
    title,
    body: latestTurnEntry(detail, 'assistant', notice.previousTailMessageId) ?? tr('Turn finished'),
  };
}

/** Mount once in the desktop's main window. Other surfaces contribute to viewing(). */
export function watchNotifications(props: {
  sessions(): readonly BrowserSession[] | null;
  bot(): BotHead | null;
  viewing(sessionId: string): boolean;
  open(sessionId: string): void;
  readSession(sessionId: string, view: SessionReadView): Promise<SessionDetail | null>;
}) {
  if (!ownTitleBar) return;
  let seen: Map<string, BrowserSession> | null = null;
  let connected = false;
  let lastBot: BotHead | null = null;
  let pending = new Map<string, Notice>();
  const inFlight = new Map<string, { kind: 'idle' | 'waiting'; cancel(): void }>();
  const settledTailById = new Map<string, string | null>();
  let badge: number | undefined;
  let checking = false;

  function clearAsyncState() {
    for (const entry of inFlight.values()) entry.cancel();
    settledTailById.clear();
  }

  cleanup(() => {
    pending.clear();
    clearAsyncState();
  });
  cleanup(
    Notifications.on('press', ({ id }) => {
      Window.get('main')?.focus();
      props.open(id);
    }),
  );

  function show(id: string, title: string, body: string) {
    void Notifications.show({ id, title, body, silent: false }).catch((reason) =>
      console.warn('Could not show notification:', reason),
    );
  }

  function resolveAndShow(id: string, notice: SessionNotice) {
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

    const view: SessionReadView = notice.kind === 'waiting' ? 'status_only' : 'turns';
    const timeout = new Promise<null>((resolve) => {
      settleTimeout = resolve;
      timer = setTimeout(() => resolve(null), READ_TIMEOUT_MS);
    });
    void Promise.race([props.readSession(id, view).catch(() => null), timeout]).then((detail) => {
      if (cancelled) return;
      cancel();
      if (props.viewing(id)) return;
      const current = seen?.get(id);
      if (!current || current.archived || current.activity !== notice.kind) return;
      const formatted = formatNotice(notice, sessionTitle(current, seen), detail);
      if (formatted) show(id, formatted.title, formatted.body);
    });
  }

  async function deliver() {
    checking = true;
    try {
      if ((await Notifications.permission()) !== 'granted') return;
      for (const [id, notice] of pending) {
        if (props.viewing(id)) continue;
        if (notice.kind === 'ready') show(id, notice.title, notice.body);
        else resolveAndShow(id, notice);
      }
    } catch (reason) {
      console.warn('Could not check notification permission:', reason);
    } finally {
      pending.clear();
      checking = false;
    }
  }

  effect(() => {
    const head = props.bot();
    if (!head) {
      pending.clear();
      clearAsyncState();
      seen = null;
      connected = false;
      return;
    }
    const sessions = props.sessions();
    const previous = seen;
    const queued = pending;
    seen = sessions ? new Map(sessions.map((row) => [row.id, row])) : null;
    pending = new Map();
    if (!sessions) clearAsyncState();
    let unread = 0;
    for (const session of sessions ?? []) {
      const { id, activity, hasUnread, tailMessageId } = session;
      if (id === head.sessionId || session.archived) continue;
      const priorRow = previous?.get(id);
      const before = priorRow && !priorRow.archived ? priorRow : undefined;
      const previousSettledTail = settledTailById.get(id) ?? null;
      if (activity === 'idle') settledTailById.set(id, tailMessageId ?? null);
      if (hasUnread) unread++;
      if (props.viewing(id)) continue;
      const waitingChild = !before && previous && (session.branch?.side || session.parentSessionId);
      if (activity === 'waiting' && (waitingChild || (before && before.activity !== activity))) {
        pending.set(id, { kind: 'waiting' });
      } else if (
        activity === 'idle' &&
        previous &&
        (before?.activity === 'working' ||
          (hasUnread && tailMessageId && tailMessageId !== before?.tailMessageId))
      ) {
        pending.set(id, { kind: 'idle', previousTailMessageId: previousSettledTail });
      } else if (
        before?.activity === activity &&
        queued.has(id) &&
        (queued.get(id)!.kind === 'waiting' || !(before.hasUnread && !hasUnread))
      ) {
        pending.set(id, queued.get(id)!);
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
          id === head.sessionId ||
          props.viewing(id) ||
          pending.has(id) ||
          current.activity !== entry.kind ||
          markedRead
        ) {
          entry.cancel();
        }
      }
      for (const id of settledTailById.keys()) {
        const current = seen.get(id);
        if (!current || current.archived || id === head.sessionId) settledTailById.delete(id);
      }
    }

    const prior = lastBot && lastBot.sessionId === head.sessionId ? lastBot : null;
    const through = Math.max(prior?.through ?? 0, head.through);
    const readThrough = Math.max(prior?.readThrough ?? 0, head.readThrough);
    if (head.isBot && head.sessionId && through > readThrough) {
      unread++;
      if (head.enabled && !props.viewing(head.sessionId)) {
        if (connected && head.through > (prior?.through ?? 0)) {
          pending.set(head.sessionId, {
            kind: 'ready',
            title: tr('Maka Bot'),
            body: head.preview,
          });
        } else if (queued.has(head.sessionId)) {
          pending.set(head.sessionId, queued.get(head.sessionId)!);
        }
      }
    }
    connected = true;
    lastBot = { ...head, through, readThrough };
    if (sessions && badge !== unread) {
      badge = unread;
      void Notifications.setBadge(unread).catch((reason) =>
        console.warn('Could not set badge:', reason),
      );
    }
    if (pending.size && !checking) untracked(() => void deliver());
  });
}
