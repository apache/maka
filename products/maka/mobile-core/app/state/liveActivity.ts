/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements. See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership. The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License. You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied. See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

import { effect, signal, Storage, network, untracked, OffscreenCanvas, Image } from 'nsh';
import { defaultBakaAppearance, type BakaAvatar } from '../../../workbench/app/bakaAppearance';
import { customAvatarImage } from '../../../workbench/app/bakaAvatarState';
import { drawAvatarStill } from '../../../workbench/app/BakaAvatarArt';
import { presetID } from './avatarPresets';
import { activityPortrait } from './activityPortrait';
import { tr } from '../locale';
import { islandWorkLookup, selectActivityHosts, activityAppearances } from './sessions';
import {
  hasAgentEndpoint,
  hostSnapshot,
  liveActivity,
  liveActivityAvailable,
  onWatchAvailability,
  watchHost,
  type AgentSessionPage,
  type HostWatch,
  type LiveActivityInput,
} from '../bridge';
import {
  showToast,
  connectedHosts,
  hostConnectionState,
  isBootstrapped,
  savedHosts,
} from './hostPool';
import { pendingForHost } from './inbox';
import { readCatalog } from './sessionCatalog';
import { liveActivityModel, type ActivityHost, type ActivityAvatar } from './liveActivityModel';

const model = liveActivityModel();
const watches = new Map<ActivityHost, ReturnType<typeof subscribe>>();
let available = false;
let started = false;
let watchId = 0;
let send = Promise.resolve();

const detailsKey = 'maka.ios.expandedIslandDetails';
const details = signal<boolean>();
export const savingIslandDetails = signal(false);
export const islandDetailsEnabled = () => details() === true;
let revision = 0;

function reportPreferenceError(cause: unknown) {
  console.warn('Could not read or update island preference', cause);
  showToast(tr('Could not read or update settings.'));
}

export async function setIslandDetails(value: boolean) {
  if (savingIslandDetails()) return;
  savingIslandDetails.set(true);
  if (!value) details.set(false);
  try {
    await Storage.setItem(detailsKey, String(value));
    details.set(value);
  } catch (cause) {
    reportPreferenceError(cause);
  } finally {
    savingIslandDetails.set(false);
  }
}

function submit(input: LiveActivityInput) {
  const ticket = ++revision;
  send = send
    .then(() => {
      if (
        input.kind === 'update' &&
        input.tasks &&
        (ticket !== revision || !islandDetailsEnabled())
      )
        delete input.tasks;
      return liveActivity(input);
    })
    .catch((cause) => {
      console.warn('Could not update Live Activity', cause);
    });
}

function connected() {
  if (!network().online) return [];
  return connectedHosts()
    .filter(({ connection }) => hasAgentEndpoint(connection))
    .map(({ host, connection }) => ({
      rootId: host.rootId,
      hostName: islandDetailsEnabled() ? host.hostName : undefined,
      generation: connection.generation,
      pendingReady: pendingForHost(host.rootId).kind === 'ready',
    }));
}

type Expression = 'working' | 'waiting';

async function renderThumbnail(source: string) {
  if (!/^data:image\/(png|jpeg|gif|webp);base64,/.test(source))
    throw new Error('Expected inline Baka image');
  const size = 20;
  const image = await Image.getSize(source);
  const canvas = new OffscreenCanvas(size, size);
  const cx = canvas.getContext('2d');
  cx.beginPath();
  cx.arc(size / 2, size / 2, size / 2, 0, Math.PI * 2);
  cx.clip();
  drawAvatarStill(cx, source, size, image);
  const blob = await canvas.convertToBlob({ scale: 1 });
  if (blob.size > 2304) throw new Error('Live Activity avatar exceeds image budget');
  return Array.from(new Uint8Array(await blob.arrayBuffer()));
}

let rendering: { rootId?: string; generation?: number; source: string; png?: number[] } | undefined;

function thumbnail(host: Pick<ActivityHost, 'rootId' | 'generation'> | undefined, source: string) {
  if (
    rendering &&
    rendering.rootId === host?.rootId &&
    rendering.generation === host?.generation &&
    rendering.source === source
  )
    return rendering.png;
  const request = { rootId: host?.rootId, generation: host?.generation, source };
  rendering = request;
  void renderThumbnail(source).then(
    (png) => {
      if (rendering !== request) return;
      rendering.png = png;
      publish();
    },
    () => {
      // Decoder errors can include the source data URI.
      if (rendering !== request) return;
      rendering = undefined;
      console.warn('Could not render Live Activity avatar; using the public Baka preset');
    },
  );
  return undefined;
}

function publish(hosts = connected()) {
  const fixed = activityPortrait();
  const appearances = fixed === null ? activityAppearances() : [];
  const host = appearances[0];
  let requested = false;
  function portrait(avatar: BakaAvatar, state: Expression, owner?: typeof host) {
    if (avatar.kind === 'preset') return presetID(avatar);
    requested = true;
    return thumbnail(owner, customAvatarImage(avatar, state, true).src);
  }
  const avatar: ActivityAvatar | undefined = fixed
    ? { kind: 'device', thumbnail: (state) => portrait(fixed, state) }
    : host
      ? {
          rootId: host.rootId,
          generation: host.generation,
          kind: host.avatar.kind === 'preset' ? 'preset' : 'custom',
          thumbnail: (state) => portrait(host.avatar, state, host),
        }
      : undefined;
  function groupPreset({ rootId, generation }: { rootId: string; generation: number }) {
    const current = appearances.find((entry) => entry?.rootId === rootId);
    return current?.generation === generation && current.avatar.kind === 'preset'
      ? presetID(current.avatar)
      : 1;
  }
  const output = model.publish(
    hosts,
    hostSnapshot()?.server?.sync,
    Date.now() / 1000,
    avatar,
    (state) => portrait(defaultBakaAppearance.avatar, state),
    fixed === null ? groupPreset : undefined,
    islandDetailsEnabled() && liveActivityAvailable() && isBootstrapped()
      ? islandWorkLookup()
      : undefined,
  );
  selectActivityHosts(fixed === null ? model.selected() : []);
  if (!requested) rendering = undefined;
  if (output) submit(output);
}

function subscribe(host: ActivityHost, input: Record<string, unknown>) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let action: 'retry' | 'read' = 'read';
  function schedule(delay: number) {
    clearTimeout(timer);
    if (available) timer = setTimeout(refresh, delay);
  }
  function refresh() {
    clearTimeout(timer);
    if (action === 'retry') watch.retry();
    else receive();
  }
  function fail(cause: unknown, source: 'watch' | 'catalog') {
    const plan = model.fail(host, source);
    if (!plan) return;
    action = plan.action;
    console.warn('Live Activity catalog failed', cause);
    publish();
    schedule(plan.delay);
  }
  function receive(page?: AgentSessionPage) {
    const request = model.receive(host);
    if (!request) return;
    action = 'read';
    clearTimeout(timer);
    const current = () => model.current(request);
    const observedAt = Date.now() / 1000;
    void readCatalog(host.rootId, 'active', current, { kind: 'head', page }).then(
      (catalog) => {
        if (!model.complete(request, catalog, observedAt)) return;
        publish();
        schedule(Math.max(1000, observedAt * 1000 + 180_000 - Date.now()));
      },
      (cause) => {
        if (current()) fail(cause, 'catalog');
      },
    );
  }
  const watch: HostWatch = watchHost<AgentSessionPage>(
    host.rootId,
    host.generation,
    'live-activity:' + host.rootId + ':' + ++watchId,
    'catalog',
    input,
    receive,
    (cause) => fail(cause, 'watch'),
  );
  return {
    stop() {
      clearTimeout(timer);
      watch();
    },
    setAvailable(active: boolean) {
      watch.setAvailable(active);
      if (active) refresh();
      else clearTimeout(timer);
    },
  };
}

export function startLiveActivityStore() {
  if (started) return;
  started = true;
  void Storage.getItem(detailsKey).then((stored) => {
    if (details() === undefined && !savingIslandDetails()) details.set(stored === 'true');
  }, reportPreferenceError);
  onWatchAvailability((active) => {
    available = active;
    for (const watch of watches.values()) watch.setAvailable(available);
  });
  let allowed: boolean | undefined;
  effect(() => {
    const enabled = liveActivityAvailable() && isBootstrapped();
    const next = enabled && islandDetailsEnabled();
    if ((liveActivityAvailable() || allowed) && allowed !== next) {
      allowed = next;
      submit({ kind: next ? 'allowDetails' : 'hideDetails' });
    }
    const all = enabled ? savedHosts() : undefined;
    const active = enabled ? connected() : undefined;
    const directory = enabled ? hostSnapshot()?.server : undefined;
    const revoked =
      !!all &&
      (directory?.sync === 'accessDenied' ||
        all.some(({ rootId }) => {
          const state = hostConnectionState(rootId);
          return (
            state.status === 'error' &&
            ['accessDenied', 'serverRevoked', 'serverNotAuthorized', 'localAccessBlocked'].includes(
              state.serverConnectFailure ?? '',
            )
          );
        }));
    const plan = model.reconcile(
      all && active
        ? { saved: all, connected: active, directory: directory?.sync, revoked }
        : undefined,
    );
    if (!plan) return;
    if (plan.clear) {
      selectActivityHosts([]);
      rendering = undefined;
      submit({ kind: 'clear' });
    }
    for (const host of plan.stop) {
      watches.get(host)?.stop();
      watches.delete(host);
    }
    if (plan.revoked) return;
    for (const { host, input } of plan.start) {
      watches.set(
        host,
        untracked(() => subscribe(host, input)),
      );
    }
    publish(active);
  });
}
