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

import type {
  SettingsSearchItem,
  UiContributionRef,
} from '../../../../packages/plugin-sdk/src/workbench.js';
import type { SettingsTabStatusTone } from './settingsTabsCore';

export const CHANNELS_SETTINGS_ID = 'channels' as const;

export interface ChannelStatusAccount {
  readonly providerPackage?: string | null | undefined;
  readonly enabled?: boolean | undefined;
  readonly status?: string | null | undefined;
  readonly statusDetail?: string | null | undefined;
  readonly pairings?:
    | ReadonlyArray<{ readonly decision?: string | null | undefined }>
    | null
    | undefined;
}

const STATUS_PRIORITY: Record<SettingsTabStatusTone, number> = {
  success: 1,
  warning: 2,
  danger: 3,
};

export function channelAccountStatusTone(
  account: ChannelStatusAccount,
): SettingsTabStatusTone | undefined {
  if (!account.enabled) return undefined;
  const status = typeof account.status === 'string' ? account.status.trim().toLowerCase() : '';
  if (status === 'error' || status === 'session_expired' || status === 'failed') {
    return 'danger';
  }
  const hasPendingPairing =
    Array.isArray(account.pairings) &&
    account.pairings.some((pairing) => pairing?.decision === 'pending');
  if (
    hasPendingPairing ||
    status === 'connecting' ||
    status === 'reconnecting' ||
    (status === 'connected' && account.statusDetail === 'context_expired')
  ) {
    return 'warning';
  }
  if (status === 'connected') return 'success';
  return undefined;
}

export function aggregateChannelStatuses(
  accounts: readonly ChannelStatusAccount[] | null | undefined,
): Record<string, SettingsTabStatusTone> {
  const result: Record<string, SettingsTabStatusTone> = {};
  if (!Array.isArray(accounts)) return result;
  for (const account of accounts) {
    const pkg = typeof account?.providerPackage === 'string' ? account.providerPackage.trim() : '';
    if (!pkg) continue;
    const tone = channelAccountStatusTone(account);
    if (!tone) continue;
    const prev = result[pkg];
    if (!prev || STATUS_PRIORITY[tone] > STATUS_PRIORITY[prev]) {
      result[pkg] = tone;
    }
  }
  return result;
}

export function resolveChannelTabStatus(
  channel: Pick<UiContributionRef, 'key' | 'instance'>,
  statusByKey?: Readonly<Record<string, SettingsTabStatusTone>> | null,
): SettingsTabStatusTone | undefined {
  if (!statusByKey) return undefined;
  return statusByKey[channel.key] ?? statusByKey[channel.instance.package.id];
}

export interface ChannelStatusRefresher {
  mount(): void;
  unmount(): void;
  refresh(): void;
}

export function createChannelStatusRefresher(options: {
  query(): Promise<readonly ChannelStatusAccount[] | null | undefined>;
  onStatuses(next: Record<string, SettingsTabStatusTone>): void;
}): ChannelStatusRefresher {
  let mountCount = 0;
  let generation = 0;
  let inFlight = false;
  let queued = false;

  const refresh = () => {
    if (mountCount === 0) return;
    if (inFlight) {
      queued = true;
      return;
    }
    const gen = ++generation;
    inFlight = true;
    queued = false;
    void options
      .query()
      .then((accounts) => {
        if (gen !== generation || mountCount === 0) return;
        options.onStatuses(aggregateChannelStatuses(accounts));
      })
      .catch(() => {})
      .finally(() => {
        inFlight = false;
        if (queued && mountCount > 0) {
          queued = false;
          refresh();
        }
      });
  };

  return {
    mount() {
      mountCount += 1;
    },
    unmount() {
      mountCount = Math.max(0, mountCount - 1);
      if (mountCount === 0) {
        generation += 1;
        queued = false;
      }
    },
    refresh,
  };
}

export function isChannelSettingsContribution(
  item: Pick<UiContributionRef, 'declaration'>,
): boolean {
  return item.declaration.kind === 'settings' && item.declaration.section === 'channels';
}

export function channelSettingsPages(settings: readonly UiContributionRef[]): UiContributionRef[] {
  return settings.filter(isChannelSettingsContribution);
}

export function resolveSelectedChannel(
  channels: readonly UiContributionRef[],
  selectedKey: string | null,
): UiContributionRef | null {
  if (channels.length === 0) return null;
  if (selectedKey !== null) {
    const matched = channels.find((item) => item.key === selectedKey);
    if (matched) return matched;
  }
  return channels[0] ?? null;
}

export function nextChannelKey(
  channels: readonly UiContributionRef[],
  currentKey: string | null,
  key: string,
): string | null {
  if (channels.length <= 1) return null;
  const currentIndex =
    currentKey === null
      ? 0
      : Math.max(
          0,
          channels.findIndex((item) => item.key === currentKey),
        );
  let nextIndex: number;
  switch (key) {
    case 'ArrowRight':
    case 'ArrowDown':
      nextIndex = (currentIndex + 1) % channels.length;
      break;
    case 'ArrowLeft':
    case 'ArrowUp':
      nextIndex = (currentIndex - 1 + channels.length) % channels.length;
      break;
    case 'Home':
      nextIndex = 0;
      break;
    case 'End':
      nextIndex = channels.length - 1;
      break;
    default:
      return null;
  }
  const target = channels[nextIndex];
  if (!target || target.key === currentKey) return null;
  return target.key;
}

export function encodeChannelSearchTarget(channelKey: string, anchorId: string | null): string {
  return JSON.stringify([channelKey, anchorId]);
}

export function decodeChannelSearchTarget(
  targetId: string,
): { channelKey: string; anchorId: string | null } | null {
  try {
    const parsed: unknown = JSON.parse(targetId);
    if (
      Array.isArray(parsed) &&
      parsed.length === 2 &&
      typeof parsed[0] === 'string' &&
      parsed[0].length > 0 &&
      (parsed[1] === null || typeof parsed[1] === 'string')
    ) {
      return { channelKey: parsed[0], anchorId: parsed[1] };
    }
  } catch {
    return null;
  }
  return null;
}

export function channelContributionKeywords(channel: UiContributionRef): string[] {
  const seen = new Set<string>();
  const push = (value: unknown) => {
    if (typeof value === 'string' && value.trim().length > 0) seen.add(value);
  };
  push(channel.id);
  push(channel.instance.package.id);
  if (channel.declaration.kind === 'settings') {
    push(channel.declaration.title.fallback);
    for (const translated of Object.values(channel.declaration.title.translations ?? {})) {
      push(translated);
    }
  }
  const presentation = channel.instance.presentation;
  push(presentation?.displayName);
  for (const localized of Object.values(presentation?.localizations ?? {})) {
    push(localized?.displayName);
  }
  return [...seen];
}

export function buildChannelSearchItems(
  channels: readonly UiContributionRef[],
  titleOf: (channel: UiContributionRef) => string,
  childItemsOf: (channel: UiContributionRef) => readonly SettingsSearchItem[],
): SettingsSearchItem[] {
  const rows: SettingsSearchItem[] = [];
  for (const channel of channels) {
    const title = titleOf(channel);
    const names = channelContributionKeywords(channel);
    if (title) names.push(title);
    const keywords = [...new Set(names)];
    rows.push({
      id: encodeChannelSearchTarget(channel.key, null),
      title,
      keywords,
    });
    for (const child of childItemsOf(channel)) {
      rows.push({
        ...child,
        id: encodeChannelSearchTarget(channel.key, child.id),
        group: child.group ?? title,
        keywords: [...child.keywords, ...keywords],
      });
    }
  }
  return rows;
}
