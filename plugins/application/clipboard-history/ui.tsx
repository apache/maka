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
import { UiError } from '../../../products/maka/workbench/app/text';
import { search } from '../../shared/quick-search';
import {
  notifyQuickToolsLocalChange,
  subscribeQuickToolsExternalApply,
} from '../../../products/maka/workbench/app/quickToolsSettingsBus';
import { sendClipboardEntryToBot } from './bot';
import {
  canSendEntryToBot,
  DEFAULT_LIMIT,
  isPinned,
  makeEntryId,
  PDF_FORMAT,
  TEXT_FORMAT,
  type HistoryEntry,
  type Limit,
  type PinBudgetError,
  type PinnedBudget,
} from './history';
import { createClipboardStore } from './store';
import { HistorySettings, type History } from './settings';

const keywords = () => localizedKeywords(['cb', 'clipboard'], 'launcher.keywords.clipboard');
const POLL_MS = 1000;
const UNPINNED_MATCH_OFFSET = 1000;

function pinBudgetUiError(reason: PinBudgetError, budget: PinnedBudget): UiError {
  if (reason === 'count') {
    return new UiError('You can pin up to {count} clipboard items.', { count: budget.maxEntries });
  }
  if (reason === 'entry_too_large') {
    return new UiError('This clipboard item is too large to pin.');
  }
  return new UiError('Pinned clipboard storage is full. Unpin an item first.');
}

/**
 * Unpinned history stays in memory only (clipboard text may be private).
 * Explicitly pinned entries are persisted in Storage within a bounded budget.
 */
function createHistory(): History {
  const entries = signal<readonly HistoryEntry[]>([]);
  const failure = signal<unknown>(null);
  const limit = signal<Limit>(DEFAULT_LIMIT);

  const store = createClipboardStore({
    storage: Storage,
    onEntriesChange: (next) => entries.set(next),
    onLimitChange: (next) => limit.set(next),
    onFailureChange: (reason) => failure.set(reason),
    onBudgetExceeded: pinBudgetUiError,
    onLimitSaved: () => notifyQuickToolsLocalChange('clipboardHistoryLimit'),
  });

  const stopExternal = subscribeQuickToolsExternalApply((next) => {
    store.applyExternalLimit(next.clipboardHistoryLimit);
  });
  cleanup(stopExternal);

  return {
    entries,
    limit,
    failure,
    rememberEntry: (entry) => store.rememberEntry(entry),
    setLimit: (next) => store.setLimit(next),
    togglePin: (id) => {
      store.togglePin(id);
    },
    remove: (id) => store.remove(id),
    clear: () => store.clear(),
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
    const scoped = input.activeEntry() !== null;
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
        ...(canSendEntryToBot(entry)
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
          ...(pinned ? { confirm: tr('Delete pinned clipboard item?') } : {}),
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
        match: scoped && hasPinned && !pinned ? match + UNPINNED_MATCH_OFFSET : match,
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
