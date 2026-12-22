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

import { effect, lifecycle, Notifications, signal, Storage, untracked } from 'nsh';
import { AppSettings } from 'nsh/mobile';
import {
  hostQuery,
  registerNotificationActions,
  watchHost,
  type AgentInteractionRecord,
  type AgentDeliveryPage,
  type AgentSession,
  type ServiceMethods,
} from '../bridge';
import type { AgentDelivery } from '../../../../../packages/plugin-sdk/src/generated/runtime';
import { tr } from '../locale';
import {
  activeHostInfo,
  hostById,
  isBootstrapped,
  joinedServer,
  openNotification,
  savedHosts,
  showToast,
} from './hostPool';
import { inboxSnapshot, reliablePendingCount, type InboxItem } from './inbox';
import {
  categories,
  notificationBinding,
  notificationTarget,
  newRequests,
  pendingGroups,
  requestCategory,
  trackTurns,
  type AlertSource,
  type Category,
} from './notificationPolicy';

const key = 'maka.ios.notifications';

const enabled = signal<Set<Category>>();
const permission = signal<Awaited<ReturnType<typeof Notifications.permission>>>();
const saving = signal(false);
export const notificationsBusy = () =>
  !enabled() || !permission() || permission() === 'unavailable' || saving();
export const notificationsDenied = () => permission() === 'denied';
export const notificationEnabled = (category: Category) =>
  permission() === 'granted' && !!enabled()?.has(category);

function report(cause: unknown) {
  console.warn('iOS notifications', cause);
}
function settingsError(cause: unknown) {
  report(cause);
  showToast(tr('Could not read or update settings.'));
}

export async function openNotificationSettings() {
  try {
    if (!(await AppSettings.open()).opened) showToast(tr('Could not read or update settings.'));
  } catch (cause) {
    settingsError(cause);
  }
}

export async function setNotification(category: Category, checked: boolean) {
  const previous = enabled();
  if (!previous || notificationsBusy()) return;
  saving.set(true);
  try {
    if (checked && permission() === 'default')
      permission.set(await Notifications.requestPermission());
    if (checked && permission() !== 'granted') return;
    const next = new Set(previous);
    if (checked) next.add(category);
    else next.delete(category);
    enabled.set(next);
    await Storage.setItem(key, [...next].join(','));
  } catch (cause) {
    enabled.set(previous);
    settingsError(cause);
  } finally {
    saving.set(false);
  }
}

type Target = { rootId: string; sessionId: string };
let visible: Target | undefined;
const delivered = new Map<
  string,
  Target & {
    category: Category;
    binding: string;
    sequence?: number;
    requestId?: string;
    id: string;
  }
>();
// A resolution can race UserNotifications' asynchronous add completion.
let writes = Promise.resolve();
function close(key: string) {
  const id = delivered.get(key)?.id;
  if (id && delivered.delete(key))
    writes = writes.then(() => Notifications.close(id)).catch(report);
}
function viewing({ rootId, sessionId }: Target) {
  return visible?.rootId === rootId && visible.sessionId === sessionId;
}
export function viewingSession(target?: Target) {
  visible = target;
  if (target) for (const [id, item] of delivered) if (viewing(item)) close(id);
}

const titles = {
  approvals: 'Needs approval',
  questions: 'Question waiting for answer',
  completed: 'Turn completed',
  failed: 'Turn failed',
} as const;

function notify(
  rootId: string,
  source: AlertSource,
  category: Category,
  notice: { sequence: number } | { requestId: string; later?: boolean },
) {
  const { sessionId, generation, sessionTitle, incognito } = source;
  const binding = notificationBinding(hostById(rootId));
  if (!binding) return;
  const sequence = 'sequence' in notice ? notice.sequence : undefined;
  const requestId = 'requestId' in notice ? notice.requestId : undefined;
  const later = 'later' in notice && notice.later;
  // Request-specific iOS ids keep old actions from targeting a replacement banner.
  // A snoozed request has its own slot so new banners don't cancel its trigger.
  const group = ['maka', category, binding, sessionId].join(':');
  const id = requestId
    ? group + ':' + encodeURIComponent(requestId) + (later ? ':later' : '')
    : group;
  const key = later ? id : group;
  if (later && delivered.get(group)?.requestId === requestId) close(group);
  // Mounted and finishing watches can report the same run, or resolve out of order.
  const previous = delivered.get(key)?.sequence;
  if (sequence !== undefined && previous !== undefined && sequence <= previous) return;
  const item = { rootId, sessionId, category, binding, sequence, requestId, id };
  if (!notificationEnabled(category) || (!later && viewing(item))) return close(key);
  if (delivered.get(key)?.id !== id) close(key);
  delivered.delete(key);
  if (delivered.size >= 64) close(delivered.keys().next().value!);
  delivered.set(key, item);
  writes = writes
    .then(async () => {
      if (delivered.get(key) !== item) return;
      const host = hostById(rootId);
      if (!host || notificationBinding(host) !== binding) return close(key);
      const title =
        !incognito && activeHostInfo(rootId)?.generation === generation ? sessionTitle.trim() : '';
      const body = [host.hostName, title].filter(Boolean).join(' · ');
      if (
        !(await Notifications.show({
          id,
          title: tr(titles[category]),
          body,
          silent: category === 'completed',
        }))
      ) {
        if (delivered.get(key) === item) delivered.delete(key);
        console.warn('iOS notification not shown');
      }
    })
    .catch(report);
}

export async function notifyEnd(
  rootId: string,
  source: AlertSource,
  candidates: readonly AgentDelivery[],
  current: () => boolean,
) {
  const { sessionId, generation } = source;
  if (!notificationBinding(hostById(rootId)) || viewing({ rootId, sessionId })) return;
  // A failed delivery may be a cancellation. Check newest first and stop
  // at the first genuine failure, without querying successful runs.
  for (let i = candidates.length - 1; i >= 0; i--) {
    const { fact, runId, sequence } = candidates[i];
    if (fact.kind !== 'ended' || !current()) return;
    if (!fact.failed) {
      if (notificationEnabled('completed')) notify(rootId, source, 'completed', { sequence });
      continue;
    }
    if (!notificationEnabled('failed')) return;
    const result = await hostQuery<ServiceMethods['agent']['execution']['output']>(
      'agent',
      'execution',
      { sessionId, runId },
      rootId,
      generation,
    );
    if (
      result.kind === 'found' &&
      result.execution.sessionId === sessionId &&
      result.execution.runId === runId &&
      result.execution.state.kind === 'failed'
    ) {
      if (current()) notify(rootId, source, 'failed', { sequence });
      return;
    }
  }
}

// Pushing a chat hides the tab bar. Popping it releases the screen but
// can leave one observed run to finish on its existing Host stream.
let watchSequence = 0;
const finishing = new Map<string, { stop: () => void; valid: () => boolean }>();

export function watchConversation(
  rootId: string,
  generation: number,
  input: { sessionId: string; after: number },
  through: number | undefined,
  runId: string | undefined,
  receive: ((page: AgentDeliveryPage) => void) | undefined,
  session?: Pick<AgentSession, 'id' | 'title' | 'incognito'>,
  observedThrough?: number,
) {
  const { sessionId } = input;
  const source = {
    sessionId,
    generation,
    sessionTitle: session?.id === sessionId ? session.title : '',
    incognito: session?.incognito,
  };
  const key = rootId + ':' + sessionId;
  finishing.get(key)?.stop();
  const binding = notificationBinding(hostById(rootId));
  const current = () =>
    activeHostInfo(rootId)?.generation === generation &&
    binding === notificationBinding(hostById(rootId));
  const valid = () =>
    !!binding && current() && (notificationEnabled('completed') || notificationEnabled('failed'));
  const turns = trackTurns(through, runId, observedThrough);
  let interrupted = false;
  const stop = () => {
    finishing.delete(key);
    watch();
  };
  const watch = watchHost<AgentDeliveryPage>(
    rootId,
    generation,
    'watch:' + key + ':' + ++watchSequence,
    'watch',
    input,
    (page) => {
      receive?.(page);
      if (page.kind === 'room') input.after = page.through;
      if (page.kind !== 'events') return;
      // through can be ahead of the last delivered page during catch-up.
      input.after = page.nextAfter;
      const candidates = turns.end(page.events, !receive);
      if (!receive && !turns.pending()) stop();
      if (candidates.length) void notifyEnd(rootId, source, candidates, current).catch(report);
    },
    (cause) => {
      interrupted = true;
      if (!receive) stop();
      console.warn('Could not watch conversation', cause);
    },
    () => {
      interrupted = false;
    },
  );
  return Object.assign(watch, {
    leave() {
      receive = undefined;
      if (interrupted || !turns.pending() || !valid()) return watch();
      watch.setAvailable(false);
      finishing.get(key)?.stop();
      if (finishing.size >= 16) finishing.values().next().value!.stop();
      finishing.set(key, { stop, valid });
    },
  });
}

export const requestedReview = signal<{ item: InboxItem; binding: string }>();

async function requestAction(
  target: Target & { binding: string },
  item: InboxItem,
  category: 'approvals' | 'questions',
  action: 'view' | 'remind',
  current: () => boolean,
) {
  const { rootId, sessionId, binding } = target;
  const {
    generation,
    summary: { requestId },
  } = item;
  const record = await hostQuery<AgentInteractionRecord | null>(
    'agent',
    'interaction',
    { sessionId, requestId },
    rootId,
    generation,
  );
  if (!current()) return;
  if (
    !record ||
    record.outcome != null ||
    record.execution.sessionId !== sessionId ||
    record.requestId !== requestId ||
    record.request.kind !== item.summary.kind ||
    activeHostInfo(rootId)?.generation !== generation ||
    notificationBinding(hostById(rootId)) !== binding ||
    !inboxSnapshot()[rootId]?.some(
      (row) =>
        row.sessionId === sessionId &&
        row.summary.requestId === requestId &&
        row.generation === generation,
    )
  )
    return showToast(tr('Request is unavailable'));
  if (action === 'view') requestedReview.set({ item: { ...item, record }, binding });
  else if (notificationEnabled(category))
    notify(rootId, item, category, { requestId, later: true });
}

export function startNotifications() {
  effect(() => {
    void registerNotificationActions(tr('View request'), tr('Remind me in 10 minutes')).catch(
      report,
    );
  });
  const pressed = signal<string>();
  let pressSequence = 0;
  let expiry: ReturnType<typeof setTimeout> | undefined;
  Notifications.on('press', ({ id }) => {
    pressSequence++;
    clearTimeout(expiry);
    // Don't navigate hours later if a cold-start Host never comes online.
    if (id.includes(':action:')) {
      expiry = setTimeout(() => {
        pressSequence++;
        pressed.set(undefined);
        showToast(tr('Request is unavailable'));
      }, 30000);
    }
    pressed.set(id);
  });
  effect(() => {
    const id = pressed();
    if (!id || !isBootstrapped()) return;
    if (id.split(':')[2]?.startsWith('server-') && joinedServer()?.sync === 'loading') return;
    const match = /:action:(view|remind)$/.exec(id);
    const notice = match ? id.slice(0, match.index) : id;
    const target = notificationTarget(notice, savedHosts());
    if (!match || !target) {
      clearTimeout(expiry);
      pressed.set(undefined);
      if (target) openNotification(target);
      return;
    }
    const [, category, , , request] = notice.split(':');
    if (!request || (category !== 'approvals' && category !== 'questions')) {
      clearTimeout(expiry);
      return pressed.set(undefined);
    }
    const items = inboxSnapshot()[target.rootId];
    if (!items || !enabled() || !permission()) return;
    pressed.set(undefined);
    const item = items.find(
      (row) =>
        row.sessionId === target.sessionId && encodeURIComponent(row.summary.requestId) === request,
    );
    if (!item || category !== requestCategory(item)) {
      clearTimeout(expiry);
      return showToast(tr('Request is unavailable'));
    }
    const sequence = pressSequence;
    const current = () => sequence === pressSequence;
    const action = match[1] === 'view' ? 'view' : 'remind';
    void requestAction(target, item, category, action, current)
      .catch((cause) => {
        report(cause);
        if (current()) showToast(tr('Request is unavailable'));
      })
      .finally(() => {
        if (current()) clearTimeout(expiry);
      });
  });
  // No request ledger survives a cold launch. Retire the previous process's
  // NSH notices; the first complete inbox for each connection is a baseline.
  void Notifications.closeAll().catch(report);
  void Storage.getItem(key).then((value) => {
    const saved = value?.split(',');
    enabled.set(new Set(categories.filter((category) => saved?.includes(category))));
  }, settingsError);
  effect(() => {
    if (lifecycle() !== 'active') return;
    void Notifications.permission().then((value) => permission.set(value), settingsError);
  });
  effect(() => {
    const hosts = savedHosts();
    const settings = enabled();
    for (const pending of finishing.values()) if (!pending.valid()) pending.stop();
    const granted = permission() === 'granted';
    for (const [id, item] of delivered) {
      if (
        !granted ||
        !settings?.has(item.category) ||
        !hosts.some((h) => h.rootId === item.rootId && notificationBinding(h) === item.binding)
      )
        close(id);
    }
  });
  let previous: ReturnType<typeof inboxSnapshot> = {};
  effect(() => {
    const next = inboxSnapshot();
    untracked(() => {
      if (notificationEnabled('approvals') || notificationEnabled('questions')) {
        // A missing host is disconnected, not an empty inbox. On reconnect
        // retire resolved notices without replaying the new baseline.
        for (const [rootId, items] of Object.entries(next)) {
          const before = previous[rootId];
          if (items === before) continue;
          const pending = pendingGroups(items);
          for (const [key, item] of delivered) {
            if (
              item.rootId === rootId &&
              item.requestId &&
              !pending.get(item.category + ':' + item.sessionId)?.has(item.requestId)
            )
              close(key);
          }
          if (!before) continue;
          for (const source of newRequests(before, items))
            notify(rootId, source, requestCategory(source), {
              requestId: source.summary.requestId,
            });
        }
      }
      previous = next;
    });
  });
  let badge: number | undefined;
  effect(() => {
    if (!isBootstrapped() || permission() !== 'granted' || !enabled()) return;
    const count =
      notificationEnabled('approvals') || notificationEnabled('questions')
        ? reliablePendingCount()
        : 0;
    if (count === undefined || count === badge) return;
    badge = count;
    void Notifications.setBadge(count).catch(report);
  });
}
