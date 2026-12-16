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
import { tr } from '../locale';
import { hostById, isBootstrapped, openNotification, savedHosts, showToast } from './hostPool';
import { inboxSnapshot, reliablePendingCount } from './inbox';
import {
  categories,
  notificationTarget,
  pendingChanges,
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
    if (!(await AppSettings.open())) showToast(tr('Could not read or update settings.'));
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
const delivered = new Map<string, Target & { category: Category; pairingId: string }>();
// A resolution can race UserNotifications' asynchronous add completion.
let writes = Promise.resolve();
function close(id: string) {
  if (delivered.delete(id)) writes = writes.then(() => Notifications.close(id)).catch(report);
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

function notify(rootId: string, sessionId: string, category: Category, show = true) {
  const pairingId = hostById(rootId)?.pairingId;
  if (!pairingId) return;
  const id = ['maka', category, pairingId, sessionId].join(':');
  const item = { rootId, sessionId, category, pairingId };
  if (!show || !notificationEnabled(category) || viewing(item)) return close(id);
  delivered.delete(id);
  if (delivered.size >= 64) close(delivered.keys().next().value!);
  delivered.set(id, item);
  writes = writes
    .then(async () => {
      if (delivered.get(id) !== item) return;
      if (
        !(await Notifications.show({
          id,
          title: tr(titles[category]),
          silent: category === 'completed',
        }))
      ) {
        if (delivered.get(id) === item) delivered.delete(id);
        console.warn('iOS notification not shown');
      }
    })
    .catch(report);
}

export async function notifyEnd(
  rootId: string,
  sessionId: string,
  failed: boolean,
  confirmFailure: () => Promise<boolean>,
  current: () => boolean,
) {
  const category = failed ? 'failed' : 'completed';
  if (
    !notificationEnabled(category) ||
    viewing({ rootId, sessionId }) ||
    !current() ||
    !hostById(rootId)?.pairingId
  )
    return;
  // The delivery bit also covers cancellation.
  if (failed && !(await confirmFailure())) return;
  if (current()) notify(rootId, sessionId, category);
}

export function startNotifications() {
  const pressed = signal<string>();
  Notifications.on('press', ({ id }) => pressed.set(id));
  effect(() => {
    const id = pressed();
    if (!id || !isBootstrapped()) return;
    pressed.set(undefined);
    const target = notificationTarget(id, savedHosts());
    if (target) openNotification(target);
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
    const granted = permission() === 'granted';
    for (const [id, item] of delivered) {
      if (
        !granted ||
        !settings?.has(item.category) ||
        !hosts.some((h) => h.pairingId === item.pairingId)
      )
        close(id);
    }
  });
  let previous: ReturnType<typeof inboxSnapshot> = {};
  effect(() => {
    const next = inboxSnapshot();
    untracked(() => {
      if (notificationEnabled('approvals') || notificationEnabled('questions')) {
        for (const rootId of new Set([...Object.keys(previous), ...Object.keys(next)])) {
          if (next[rootId] === previous[rootId]) continue;
          for (const { sessionId, category, show } of pendingChanges(
            previous[rootId],
            next[rootId] ?? [],
          ))
            notify(rootId, sessionId, category, show);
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
