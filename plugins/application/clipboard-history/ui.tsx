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

import { cleanup, computed, effect, platform, signal, Storage, type JSX } from 'nsh';
import type { ApplicationHost } from 'maka/host';
import type { UiEmbeddedViewProps, UiModule } from '../../../packages/plugin-sdk/src/workbench.js';
import {
  quickToolView,
  type QuickAction,
  type QuickItem,
  type QuickToolInput,
} from '../../../packages/plugin-sdk/src/workbench-views.js';
import { createHost, type Host, type Output } from '../../../products/maka/workbench/app/host';
import { currentLocale, localizedKeywords, tr } from '../../../products/maka/workbench/app/locale';
import { roomResult } from '../../../products/maka/workbench/app/roomMessage';
import { search } from '../../shared/quick-search';
import {
  notifyQuickToolsLocalChange,
  subscribeQuickToolsExternalApply,
} from '../../../products/maka/workbench/app/quickToolsSettingsBus';
import { sendClipboardEntryToBot } from './bot';
import {
  botPayloadForEntry,
  DEFAULT_LIMIT,
  deleteEntry,
  isPinned,
  LIMITS,
  makeEntryId,
  mergePinnedEntries,
  parsePinnedEntries,
  PDF_FORMAT,
  PINNED_STORAGE_KEY,
  remember,
  serializePinnedEntries,
  TEXT_FORMAT,
  togglePin,
  trimHistory,
  type HistoryEntry,
  type Limit,
} from './history';
import { HistorySettings, type History } from './settings';

const keywords = () => localizedKeywords(['cb', 'clipboard'], 'launcher.keywords.clipboard');
const POLL_MS = 1000;
const LIMIT_KEY = 'maka.clipboard-history.limit';
const UNPINNED_MATCH_OFFSET = 1000;

/**
 * Unpinned history stays in memory only (clipboard text may be private).
 * Explicitly pinned entries are persisted in Storage so they survive restarts.
 */
function createHistory(): History {
  const entries = signal<readonly HistoryEntry[]>([]);
  const failure = signal<unknown>(null);
  const limit = signal<Limit>(DEFAULT_LIMIT);
  // A limit chosen before the stored one arrives wins over it.
  let chosen = false;
  let pinnedLoaded = false;
  let clearedBeforeLoad = false;
  let dirtyBeforeLoad = false;
  const skippedBeforeLoad = new Set<string>();
  let saving: Promise<void> = Promise.resolve();

  const persistPinned = () => {
    if (!pinnedLoaded) {
      dirtyBeforeLoad = true;
      return;
    }
    const serialized = serializePinnedEntries(entries());
    saving = saving
      .then(() => Storage.setItem(PINNED_STORAGE_KEY, serialized))
      .catch((reason) => failure.set(reason));
  };

  Storage.getItem(LIMIT_KEY).then(
    (stored) => {
      const value = Number(stored);
      if (!chosen && LIMITS.includes(value as Limit)) {
        limit.set(value as Limit);
        entries.set(trimHistory(entries(), value as Limit));
      }
    },
    (reason) => failure.set(reason),
  );

  Storage.getItem(PINNED_STORAGE_KEY).then(
    (stored) => {
      pinnedLoaded = true;
      if (clearedBeforeLoad) {
        if (dirtyBeforeLoad) persistPinned();
        return;
      }
      try {
        const loaded = parsePinnedEntries(stored);
        if (loaded.length > 0) {
          entries.set(mergePinnedEntries(entries(), loaded, limit(), skippedBeforeLoad));
        }
        if (dirtyBeforeLoad) persistPinned();
      } catch (reason) {
        failure.set(reason);
      }
    },
    (reason) => {
      pinnedLoaded = true;
      failure.set(reason);
    },
  );

  const stopExternal = subscribeQuickToolsExternalApply((next) => {
    chosen = true;
    limit.set(next.clipboardHistoryLimit);
    entries.set(trimHistory(entries(), next.clipboardHistoryLimit));
  });
  cleanup(stopExternal);

  return {
    entries,
    limit,
    failure,
    rememberEntry(entry) {
      const before = entries();
      const next = remember(before, entry, limit());
      entries.set(next);
      // Persist if an already-pinned entry was refreshed with updated timestamp/metadata.
      if (serializePinnedEntries(before) !== serializePinnedEntries(next)) {
        persistPinned();
      }
    },
    setLimit(next) {
      chosen = true;
      limit.set(next);
      entries.set(trimHistory(entries(), next));
      const value = String(next);
      saving = saving
        .then(async () => {
          await Storage.setItem(LIMIT_KEY, value);
          notifyQuickToolsLocalChange('clipboardHistoryLimit');
        })
        .catch((reason) => failure.set(reason));
    },
    togglePin(id) {
      const before = entries();
      const target = before.find((item) => item.id === id);
      if (!target) return;
      if (!pinnedLoaded && isPinned(target)) skippedBeforeLoad.add(id);
      const next = togglePin(before, id, Date.now(), limit());
      entries.set(next);
      persistPinned();
    },
    remove(id) {
      const before = entries();
      const target = before.find((item) => item.id === id);
      if (!target) return;
      if (!pinnedLoaded) skippedBeforeLoad.add(id);
      const next = deleteEntry(before, id);
      entries.set(next);
      if (isPinned(target)) persistPinned();
    },
    clear() {
      if (!pinnedLoaded) clearedBeforeLoad = true;
      const hadPinned = entries().some(isPinned);
      entries.set([]);
      if (hadPinned || clearedBeforeLoad) persistPinned();
    },
  };
}

function watchClipboard(host: ApplicationHost, history: History) {
  let active = true;
  let seen: number | null = null;
  let reading = false;
  let readFailure: unknown = null;
  const poll = () => {
    if (reading) return;
    reading = true;
    host
      .clipboardHistoryChange(seen)
      .then(({ change, entry }) => {
        if (!active) return;
        if (readFailure !== null && history.failure() === readFailure) history.failure.set(null);
        readFailure = null;
        // The first read only learns the position; what was already there is not history.
        if (seen !== null && entry) {
          const copiedAt = Date.now();
          history.rememberEntry({
            id: makeEntryId(copiedAt, change),
            change,
            copiedAt,
            ...entry,
          });
        }
        seen = change;
      })
      .catch((reason) => {
        if (!active) return;
        readFailure = reason;
        history.failure.set(reason);
      })
      .finally(() => {
        reading = false;
      });
  };
  poll();
  const timer = setInterval(poll, POLL_MS);
  cleanup(() => {
    active = false;
    clearInterval(timer);
  });
}

function entryTitle(entry: HistoryEntry): string {
  if (entry.paths.length)
    return entry.paths
      .map((p) =>
        p.slice(
          Math.max(p.lastIndexOf('/'), platform.os === 'windows' ? p.lastIndexOf('\\') : -1) + 1,
        ),
      )
      .join(' · ');
  if (entry.format === TEXT_FORMAT) return entry.data.replace(/\s+/g, ' ').trim().slice(0, 200);
  const type =
    entry.format === PDF_FORMAT
      ? 'PDF'
      : `${tr('Image')} · ${entry.format.split('.').pop()!.toUpperCase()}`;
  const bytes =
    Math.floor((entry.data.length * 3) / 4) -
    (entry.data.endsWith('==') ? 2 : entry.data.endsWith('=') ? 1 : 0);
  return `${type} · ${Math.ceil(bytes / 1024)} KB`;
}

function ClipboardHistory(props: {
  input: QuickToolInput;
  history: History;
  host: ApplicationHost;
  appHost: Host;
}) {
  const { input, history, appHost } = props;
  let alive = true;
  let sendingToBot = false;
  cleanup(() => {
    alive = false;
  });

  watchClipboard(props.host, history);
  effect(() => {
    if (history.failure() !== null) input.report(history.failure());
  });

  const openBotSession = async (): Promise<string> => {
    const receipt = await appHost.control('openBot', {});
    const result = roomResult<Output<'agent', 'openBot'>>(receipt.reply);
    if (result.kind !== 'opened') throw Error(result.reason);
    return result.sessionId;
  };

  const sendToBot = async (entry: HistoryEntry) => {
    if (!alive || sendingToBot) return;
    sendingToBot = true;
    try {
      await sendClipboardEntryToBot(entry, {
        isActive: () => alive && input.visible(),
        openBotSession,
        openSession: (sessionId, options) => input.openSession(sessionId, options),
        beginIntake: (sessionId, intake) => appHost.session(sessionId).beginIntake(intake),
      });
    } catch (reason) {
      if (alive) input.report(reason);
    } finally {
      sendingToBot = false;
    }
  };

  const items = computed(() => {
    const found = search(history.entries(), input.query(), keywords(), (entry) =>
      entry.paths.length
        ? entry.paths
        : entry.format === TEXT_FORMAT
          ? [entry.data]
          : [entryTitle(entry)],
    );
    const hasPinned = found.some(({ item }) => isPinned(item));
    return found.map(({ item: entry, match }): QuickItem => {
      const pinned = isPinned(entry);
      const actions: QuickAction[] = [
        {
          icon: 'pin',
          title: pinned ? tr('Unpin') : tr('Pin'),
          shortcut: 'mod+shift+p',
          run: () => history.togglePin(entry.id),
        },
        ...(botPayloadForEntry(entry) !== null
          ? [
              {
                icon: 'bot' as const,
                title: tr('Send to Maka Bot'),
                shortcut: 'mod+shift+enter',
                run: () => void sendToBot(entry),
              },
            ]
          : []),
        {
          icon: 'trash',
          startsGroup: true,
          destructive: true,
          title: tr('Delete'),
          shortcut: 'mod+shift+backspace',
          run: () => history.remove(entry.id),
        },
      ];
      return {
        id: entry.id,
        title: entryTitle(entry),
        image: entry.thumbnail ? () => entry.thumbnail ?? undefined : undefined,
        detail: entry.paths.length ? entry.paths.join(' · ') : undefined,
        pinned,
        section: hasPinned ? (pinned ? tr('Pinned') : tr('Recent')) : undefined,
        icon:
          entry.paths.length || entry.format === PDF_FORMAT
            ? 'file'
            : entry.format === TEXT_FORMAT
              ? 'clipboard'
              : 'camera',
        source: tr('Clipboard'),
        action: tr('Copy and close'),
        match: pinned ? match : match + UNPINNED_MATCH_OFFSET,
        actions,
        run: () => void props.host.restoreClipboardEntry(entry).then(input.close, input.report),
      };
    });
  });

  input.attach({
    emptyMessage: () => (history.entries().length === 0 ? tr('No clipboard history yet.') : ''),
    items,
    preview(id) {
      const entry = history.entries().find((it) => it.id === id);
      if (!entry) return undefined;
      const format = entry.paths.length
        ? tr('Files')
        : entry.format === TEXT_FORMAT
          ? tr('Clipboard text')
          : entry.format.split('.').pop()!.toUpperCase();
      const fields = [{ label: tr('Clipboard format'), value: format }];
      if (entry.dimensions)
        fields.push({
          label: tr('Pixel dimensions'),
          value: entry.dimensions + ' px',
        });
      if (isPinned(entry))
        fields.push({
          label: tr('Pinned'),
          value: new Date(entry.pinnedAt!).toLocaleString(currentLocale()),
        });
      fields.push({
        label: tr('Copied at'),
        value: new Date(entry.copiedAt).toLocaleString(currentLocale()),
      });
      return {
        image: entry.preview ?? undefined,
        text: entry.paths.length
          ? entry.paths.join('\n')
          : entry.format === TEXT_FORMAT
            ? entry.data
            : undefined,
        fields,
      };
    },
    entries: () => [
      {
        id: 'history',
        title: tr('Clipboard history'),
        icon: 'clipboard',
        keywords: keywords(),
        maxItems: 'unlimited',
      },
    ],
  });
  return null;
}

export const activate: UiModule<JSX.Element>['activate'] = (context) => {
  const history = platform.os === 'macos' || platform.os === 'windows' ? createHistory() : null;
  const appHost = history ? createHost(context.application) : null;
  return {
    exports: {
      tool: {
        kind: 'view',
        contract: quickToolView.id,
        render: ({ input }: UiEmbeddedViewProps<QuickToolInput, JSX.Element>) =>
          history && appHost ? (
            <ClipboardHistory
              input={input}
              history={history}
              host={context.application as ApplicationHost}
              appHost={appHost}
            />
          ) : null,
      },
      history: {
        kind: 'settings',
        render: () => (history ? <HistorySettings history={history} /> : null),
      },
    },
  };
};
