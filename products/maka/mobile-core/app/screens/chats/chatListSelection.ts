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

import type { AgentSession, ServiceMethods } from '../../bridge';

type Source = Pick<AgentSession, 'kind' | 'archived' | 'parentSessionId'> & {
  branch: { side?: boolean } | null;
};

export function canMoveToGroup(source: Source | undefined) {
  return (
    source?.kind === 'agent' && !source.archived && !source.branch?.side && !source.parentSessionId
  );
}

type Chat = {
  key: string;
  rootId: string;
  hostName: string;
  session: Source &
    Pick<AgentSession, 'id' | 'revision' | 'activity'> & {
      hasActiveChildren?: boolean;
      workspace: { path: string };
    };
};

export type Target = Chat & { generation: number };
export type Selection = ReadonlyMap<string, Target>;
export type ChatAction = 'archive' | 'restore' | 'delete' | 'move';

export function adjacentChat<T extends { key: string }>(
  rows: Iterable<T>,
  current: string,
  step: -1 | 1,
): T | undefined {
  let first: T | undefined;
  let previous: T | undefined;
  let found = false;
  for (const row of rows) {
    first ??= row;
    if (found && step === 1) return row;
    if (row.key === current) {
      if (step === -1 && previous) return previous;
      found = true;
    }
    previous = row;
  }
  if (!found || first === previous) return;
  return step === 1 ? first : previous;
}

export function adjacentChatKey(
  rows: Iterable<Pick<Chat, 'key'>>,
  current: string | undefined,
  step: -1 | 1,
): string | undefined {
  let previous: string | undefined;
  for (const { key } of rows) {
    if (step === 1 && previous === current) return key;
    if (step === -1 && key === current) return previous ?? key;
    previous = key;
  }
  return current === undefined || previous === current ? previous : undefined;
}

export function selectableChats(
  rows: Iterable<Chat>,
  generations: ReadonlyMap<string, number>,
  archived: boolean,
  limit = Infinity,
): Selection {
  const choices = new Map<string, Target>();
  for (const row of rows) {
    const generation = generations.get(row.rootId);
    if (
      generation === undefined ||
      row.session.activity !== 'idle' ||
      row.session.hasActiveChildren ||
      row.session.archived !== archived
    )
      continue;
    choices.set(row.key, { ...row, generation });
    if (choices.size === limit) break;
  }
  return choices;
}

export function reconcile(selected: Selection, choices: Selection): Selection {
  const kept = new Map<string, Target>();
  for (const [key, previous] of selected) {
    const current = choices.get(key);
    if (
      current &&
      current.generation === previous.generation &&
      current.session.revision === previous.session.revision &&
      current.session.archived === previous.session.archived &&
      current.session.kind === previous.session.kind
    )
      kept.set(key, current);
  }
  return kept;
}

export function toggleChat(selected: Selection, choices: Selection, key: string): Selection {
  const next = new Map(selected);
  const target = choices.get(key);
  if (!next.delete(key) && target) next.set(key, target);
  return next;
}

export function toggleAll(selected: Selection, choices: Selection): Selection {
  if (selected.size !== choices.size) return choices;
  for (const key of choices.keys()) if (!selected.has(key)) return choices;
  return new Map();
}

export function planBatch(selected: Selection, choices: Selection, action: ChatAction) {
  const current = reconcile(selected, choices);
  const byHost = new Map<string, Target[]>();
  const unavailable: Target[] = [];
  for (const [key, original] of selected) {
    const item = current.get(key);
    if (
      !item ||
      (action === 'move' && !canMoveToGroup(item.session)) ||
      (action === 'archive' && item.session.archived) ||
      (action === 'restore' && !item.session.archived)
    ) {
      unavailable.push(original);
      continue;
    }
    const group = byHost.get(item.rootId);
    if (group) group.push(item);
    else byHost.set(item.rootId, [item]);
  }
  return { byHost, unavailable, mixedMove: action === 'move' && byHost.size > 1 };
}

export type Outcome =
  | { target: Target; kind: 'changed' | 'unchanged' }
  | { target: Target; kind: 'failed'; error: string };

export function summarizeBatch(results: readonly Outcome[]) {
  const failed = new Map<string, Target>();
  const errors = new Map<string, number>();
  let unchanged = 0;
  for (const outcome of results) {
    if (outcome.kind === 'unchanged') unchanged++;
    if (outcome.kind !== 'failed') continue;
    const { target, error } = outcome;
    failed.set(target.key, target);
    const detail = target.hostName + ': ' + error;
    errors.set(detail, (errors.get(detail) ?? 0) + 1);
  }
  return { succeeded: results.length - failed.size - unchanged, unchanged, failed, errors };
}

export function beginBatch(
  active: () => boolean,
  epoch: () => number,
  selected: () => Selection | null,
) {
  const start = epoch();
  const snapshot = selected();
  const current = () => start === epoch() && active();
  return {
    current,
    canConfirm(choices: Selection) {
      return (
        current() &&
        !!snapshot?.size &&
        snapshot === selected() &&
        reconcile(snapshot, choices).size === snapshot.size
      );
    },
    settle(results: readonly Outcome[]) {
      if (!current()) return;
      const selection = selected();
      if (!selection) return;
      const summary = summarizeBatch(results);
      const remaining = reconcile(summary.failed, selection);
      return { ...summary, remaining: remaining.size ? remaining : null };
    },
  };
}

export function canMarkUnreadRows(
  rows: Iterable<{
    rootId: string;
    session: Pick<AgentSession, 'hasUnread' | 'tailMessageId'>;
  }>,
  generations: ReadonlyMap<string, number>,
) {
  for (const { rootId, session } of rows) {
    if (session.hasUnread && (!generations.has(rootId) || !session.tailMessageId)) return false;
  }
  return true;
}

export function unreadTargets(
  rows: Iterable<{
    rootId: string;
    session: Pick<AgentSession, 'id' | 'tailMessageId' | 'hasUnread' | 'archived'>;
  }>,
  generations: ReadonlyMap<string, number>,
) {
  const targets = new Map<
    string,
    { generation: number; messages: { sessionId: string; messageId: string }[] }
  >();
  for (const { rootId, session } of rows) {
    const generation = generations.get(rootId);
    if (
      generation === undefined ||
      session.archived ||
      !session.hasUnread ||
      !session.tailMessageId
    )
      continue;
    const host = targets.get(rootId) ?? { generation, messages: [] };
    host.messages.push({ sessionId: session.id, messageId: session.tailMessageId });
    targets.set(rootId, host);
  }
  return targets;
}

export function bakaReadTarget(baka: {
  host: { rootId: string };
  generation: number;
  outbox?: Pick<
    ServiceMethods['agent']['bakaOutbox']['output'],
    'sessionId' | 'through' | 'readThrough'
  >;
  session?: { session: Pick<AgentSession, 'hasUnread' | 'tailMessageId'> };
}) {
  const { outbox, generation, host } = baka;
  if (!outbox?.sessionId) return;
  const through = outbox.through > outbox.readThrough ? outbox.through : undefined;
  const row = baka.session?.session;
  const messageId = row?.hasUnread ? row.tailMessageId : undefined;
  if (!through && !messageId) return;
  return { rootId: host.rootId, generation, sessionId: outbox.sessionId, through, messageId };
}
