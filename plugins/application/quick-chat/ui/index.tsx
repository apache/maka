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

import { cleanup, computed, effect, signal, untracked, type JSX } from 'nsh';
import type { AgentCreated, AgentSession } from '../../../../packages/plugin-sdk/src/index.js';
import type {
  UiEmbeddedViewProps,
  UiModule,
  UiService,
} from '../../../../packages/plugin-sdk/src/workbench.js';
import {
  quickToolView,
  type QuickFallback,
  type QuickItem,
  type QuickToolInput,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { afterKeyword } from '../../../shared/quick-search';
import { createBrowsing } from '../../../../products/maka/workbench/app/browsing';
import { isReplyWithActions } from '../../../../products/maka/workbench/app/history';
import { createHost, type Host, type Output } from '../../../../products/maka/workbench/app/host';
import { messageTime } from '../../../../products/maka/workbench/app/localDayClock';
import { localizedKeywords, tr } from '../../../../products/maka/workbench/app/locale';
import {
  rememberUsedRole,
  type RoleSummary,
} from '../../../../products/maka/workbench/app/roleSettingsState';
import { roomResult } from '../../../../products/maka/workbench/app/roomMessage';

const bakaKeywords = () =>
  localizedKeywords(['baka', 'Baka', 'Maka Baka'], 'launcher.keywords.baka');
const sessionKeywords = () => localizedKeywords(['session', 'chat'], 'launcher.keywords.session');

function watchUnread(
  host: Host,
  fail: (reason: unknown) => void,
  bakaId: (id: string | null) => void,
) {
  const unread = signal<{ preview: string; at: number } | null>(null);
  let alive = true;
  let stream:
    | { next(): Promise<Output<'agent', 'watchBakaOutbox'> | null>; close(): Promise<void> }
    | undefined;
  cleanup(() => {
    alive = false;
    void stream?.close().catch(fail);
  });
  void (async () => {
    stream = await host.subscribe('agent', 'watchBakaOutbox', { limit: 0 });
    if (!alive) return void (await stream.close());
    for (;;) {
      const head = await stream.next();
      if (!alive || head === null) return;
      bakaId(head.sessionId ?? null);
      if (!head.isBaka || head.through <= head.readThrough) {
        unread.set(null);
        continue;
      }
      const page = await host.query('agent', 'bakaOutbox', {
        after: head.through - 1,
        limit: 1,
      });
      if (!alive) return;
      unread.set({ preview: head.preview, at: page.messages[0]!.at });
    }
  })().catch((reason) => {
    if (alive) fail(reason);
  });
  return unread;
}

type ReplyPreview = { at: number; text: string };

async function readReply(
  host: Host,
  session: AgentSession,
  messageId: string,
): Promise<ReplyPreview | null> {
  const page = await host.query('agent', 'history', {
    sessionId: session.id,
    position: { kind: 'tail' },
    view: 'chat',
    includeThinking: false,
  });
  if (page.kind !== 'ready') return null;
  const matches = (chunk: (typeof page.chunks)[number]) =>
    chunk.messageId === messageId && isReplyWithActions(chunk);
  let parts = page.chunks.filter(matches);
  const first = parts[0];
  if (first && first.offset > 0) {
    // A long reply can fill the whole tail page; re-read from its start at the same fence.
    const start = await host.query('agent', 'history', {
      sessionId: session.id,
      through: page.through,
      view: 'chat',
      includeThinking: false,
      position: { kind: 'row', position: first.position, field: 'body' },
    });
    if (start.kind !== 'ready') return null;
    parts = start.chunks.filter(matches);
  }
  const text = parts
    .map((part) => part.text)
    .join('')
    .replace(/\s+/g, ' ')
    .trim();
  if (!text) return null;
  return {
    text: Array.from(text).slice(0, 160).join(''),
    at: parts[0]!.timestamp ?? session.updatedAt,
  };
}

// Share the Host's unread cursor with the main app; rendering a suggestion is read-only.
function unreadSessionItems(
  host: Host,
  bakaId: () => string | null | undefined,
  visible: () => boolean,
  openSession: (id: string) => void,
) {
  const catalog = createBrowsing(host);
  effect(() => {
    if (catalog.hasMore() && !catalog.loading() && !catalog.error())
      untracked(() => void catalog.loadMore());
  });
  const sessions = computed(() =>
    catalog
      .sessions()
      .filter(
        (s) =>
          bakaId() !== undefined &&
          s.id !== bakaId() &&
          !s.parentSessionId &&
          !s.archived &&
          s.hasUnread &&
          s.activity === 'idle' &&
          !!s.tailMessageId,
      ),
  );
  type Entry = { tail: string; result: Promise<ReplyPreview | null> };
  const cache = new Map<string, Entry>();
  const previews = signal<ReadonlyMap<string, { tail: string; reply: ReplyPreview | null }>>(
    new Map(),
  );
  effect(() => {
    const current = sessions();
    visible();
    let active = true;
    cleanup(() => {
      active = false;
    });
    const ids = new Set(current.map((session) => session.id));
    for (const id of cache.keys()) if (!ids.has(id)) cache.delete(id);
    const reads = current.map(async (session) => {
      const tail = session.tailMessageId!;
      let entry = cache.get(session.id);
      if (!entry || entry.tail !== tail) {
        entry = { tail, result: readReply(host, session, tail) };
        cache.set(session.id, entry);
      }
      try {
        return [session.id, { tail, reply: await entry.result }] as const;
      } catch {
        if (cache.get(session.id) === entry) cache.delete(session.id);
        return [session.id, { tail, reply: null }] as const;
      }
    });
    void Promise.all(reads).then((results) => {
      if (active) previews.set(new Map(results));
    });
  });
  return (): QuickItem[] =>
    sessions().flatMap((s) => {
      const found = previews().get(s.id);
      const reply = found?.tail === s.tailMessageId ? found?.reply : null;
      return reply
        ? [
            {
              id: s.id,
              title: s.title,
              detail: reply.text,
              icon: 'note',
              source: tr('Session chat'),
              action: tr('Open'),
              match: 0,
              recommendedAt: reply.at,
              run: () => openSession(s.id),
            },
          ]
        : [];
    });
}

function QuickChatTool(props: { input: QuickToolInput; agent: UiService; host: Host }) {
  const { input, agent, host } = props;
  const sessions = signal<AgentSession[]>([]);
  const roles = signal<RoleSummary[]>([]);
  const bakaId = signal<string | null | undefined>(undefined);
  const unread = signal<{ preview: string; at: number } | null>(null);

  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const report = (reason: unknown) => {
    if (alive) input.report(reason);
  };

  let busy = false;
  const openBakaSession = async (): Promise<string> => {
    const receipt = await agent.mutation('openBaka', {});
    const result = roomResult<Output<'agent', 'openBaka'>>(receipt.reply);
    if (result.kind !== 'opened') throw Error(result.reason);
    return result.sessionId;
  };
  const createSession = async (sessionId: string, role?: RoleSummary): Promise<string> => {
    const source = (await agent.query('observe', { sessionId })) as Output<'agent', 'observe'>;
    const workspace =
      role?.workspace === 'worktree' && source.session.workspace.path
        ? ({ kind: 'isolated_git', path: source.session.workspace.path } as const)
        : ({ kind: 'session', sessionId } as const);
    const receipt = await agent.mutation('create', {
      title: role ? role.name : tr('New conversation'),
      automaticTitle: true,
      labels: [],
      workspace,
      ...(role
        ? {
            role: role.slug,
            roleLocation: role.location,
            ...(!role.backendDisplay
              ? { backend: source.session.backend ?? source.rememberedBackend }
              : {}),
          }
        : { backend: source.session.backend ?? source.rememberedBackend }),
    });
    const result = roomResult<AgentCreated>(receipt.reply);
    if (result.kind !== 'created') throw Error(result.reason);
    return result.session.id;
  };
  const askBaka = async (text: string) => {
    if (!alive || busy) return;
    const trimmed = text.trim();
    if (!trimmed && !input.visible()) input.open();
    busy = true;
    try {
      const sessionId = await openBakaSession();
      if (!alive || !input.visible()) return;
      await input.openSession(sessionId, {
        target: 'launcher',
        ...(trimmed ? { initialMessage: trimmed, preserveDraft: true } : {}),
      });
    } catch (reason) {
      report(reason);
    } finally {
      busy = false;
    }
  };
  const openExistingSession = async (id: string) => {
    if (!alive || busy) return;
    busy = true;
    try {
      await input.openSession(id, { target: 'launcher' });
    } catch (reason) {
      report(reason);
    } finally {
      busy = false;
    }
  };
  const createAndOpenSession = async (role?: RoleSummary) => {
    if (!alive || busy) return;
    busy = true;
    try {
      const source = input.currentSession() ?? (await openBakaSession());
      if (!alive || !input.visible()) return;
      const id = await createSession(source, role);
      if (!alive || !input.visible()) return;
      const opened = await input.openSession(id, { target: 'launcher' });
      if (alive && opened && role) rememberUsedRole(role.slug, host.rootId);
    } catch (reason) {
      report(reason);
    } finally {
      busy = false;
    }
  };

  const unreadItems = unreadSessionItems(host, bakaId, input.visible, (id) => {
    void openExistingSession(id);
  });
  effect(() => {
    if (!input.visible()) return;
    const current = watchUnread(host, report, (id) => bakaId.set(id));
    effect(() => unread.set(current()));
  });

  const inBaka = () => input.visible() && input.activeEntry() === 'baka';
  const bakaQuery = () => (inBaka() ? (afterKeyword(input.query(), bakaKeywords()) ?? '') : null);
  const inSessions = () => input.visible() && input.activeEntry() === 'sessions';
  const sessionQuery = () =>
    inSessions() ? (afterKeyword(input.query(), sessionKeywords()) ?? '') : null;
  const home = () => input.activeEntry() === null && !input.query().trim();

  effect(() => {
    const text = sessionQuery();
    const currentId = input.currentSession();
    sessions.set([]);
    roles.set([]);
    if (text === null) return;
    let queryAlive = true;
    cleanup(() => {
      queryAlive = false;
    });
    void Promise.all([
      host.query('agent', 'list', {
        kind: 'agent',
        filter: 'all',
        rootsOnly: true,
        titleQuery: text,
        position: { kind: 'start' },
      }),
      host.query('agent', 'bakaOutbox', { limit: 0 }),
      host
        .query('agent', 'roles', currentId ? { sessionId: currentId } : {})
        .catch(() => ({ roles: [] as RoleSummary[] })),
    ])
      .then(([page, baka, rolePage]) => {
        if (!queryAlive) return;
        sessions.set(page.sessions.filter((s) => s.id !== baka.sessionId));
        const q = text.trim().toLowerCase();
        roles.set(
          rolePage.roles.filter((role) => {
            if (role.overridden || role.availability.kind !== 'available') return false;
            if (!q) return true;
            return (
              role.name.toLowerCase().includes(q) ||
              role.slug.toLowerCase().includes(q) ||
              (role.description ?? '').toLowerCase().includes(q)
            );
          }),
        );
      })
      .catch((reason) => {
        if (queryAlive) report(reason);
      });
  });

  input.attach({
    entries: () => [
      {
        id: 'baka',
        title: tr('Baka'),
        icon: 'baka',
        keywords: bakaKeywords(),
        placeholder: tr('Ask Baka'),
        scopeable: true,
        detail: unread()?.preview,
        unread: unread() !== null,
        recommendedAt: unread()?.at,
        trailing: unread() ? messageTime(unread()!.at) : undefined,
        run: () => void askBaka(''),
      },
      {
        id: 'sessions',
        title: tr('Session chat'),
        icon: 'maka',
        keywords: sessionKeywords(),
      },
    ],
    fallbacks: (): readonly QuickFallback[] => [
      {
        id: 'ask-maka',
        title: tr('Ask Baka'),
        placement: 'row',
        run: (text) => void askBaka(text),
      },
    ],
    items(): readonly QuickItem[] {
      const prompt = bakaQuery();
      if (prompt !== null) {
        const trimmed = prompt.trim();
        return [
          {
            id: trimmed ? 'ask-baka' : 'open-baka',
            title: trimmed || tr('Baka'),
            detail: trimmed ? undefined : unread()?.preview,
            icon: 'baka',
            source: '',
            action: trimmed ? tr('Ask Baka') : tr('Open'),
            match: 0,
            run: () => void askBaka(trimmed),
          },
        ];
      }
      const text = sessionQuery();
      if (text === null) return home() ? unreadItems() : [];
      const roleItems: QuickItem[] = roles().map((role) => ({
        id: `role/${role.location}/${role.slug}`,
        title: role.name,
        detail:
          [
            role.backendDisplay?.label ?? tr('Follow default'),
            role.permissions === 'read_only'
              ? tr('Read-only')
              : role.permissions === 'workspace_write'
                ? tr('Workspace write')
                : null,
            role.workspace === 'worktree' ? tr('Worktree') : null,
            role.description,
          ]
            .filter(Boolean)
            .join(' · ') || undefined,
        icon: 'maka',
        source: tr('Roles'),
        action: tr('Open'),
        match: 0,
        run: () => void createAndOpenSession(role),
      }));
      const items: QuickItem[] = [
        ...roleItems,
        ...sessions().map((s) => ({
          id: s.id,
          title: s.title,
          icon: 'note' as const,
          source: tr('Session chat'),
          action: tr('Open'),
          match: 0,
          run: () => void openExistingSession(s.id),
        })),
      ];
      if (!text.trim()) {
        items.unshift({
          id: 'new-session',
          title: tr('Start a new conversation'),
          icon: 'note',
          source: tr('Session chat'),
          action: tr('Open'),
          match: 0,
          run: () => void createAndOpenSession(),
        });
      }
      return items;
    },
  });
  return null;
}

export const activate: UiModule<JSX.Element>['activate'] = (context) => {
  const agent = context.services.agent?.[0];
  if (!agent) throw new Error('Quick Chat requires the agent service.');
  const host = createHost(context.application);
  return {
    exports: {
      tool: {
        kind: 'view',
        contract: quickToolView.id,
        render: ({ input }: UiEmbeddedViewProps<QuickToolInput, JSX.Element>) => (
          <QuickChatTool input={input} agent={agent} host={host} />
        ),
      },
    },
  };
};
