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

import { Clipboard, computed, openUrl, signal, Storage, type JSX } from 'nsh';
import type {
  UiEmbeddedViewProps,
  UiModule,
  UiViewProps,
} from '../../../packages/plugin-sdk/src/workbench.js';
import {
  quickToolView,
  type SettingsPageInput,
  type QuickEntry,
  type QuickItem,
  type QuickToolInput,
} from '../../../packages/plugin-sdk/src/workbench-views.js';
import { localizedKeywords, tr } from '../../shared/ui/locale';
import { afterKeyword, search } from '../../shared/quick-search';
import {
  compactLinkPreview,
  compactSnippetPreview,
  createPendingEditQueue,
  draftProblem,
  expandSafeLink,
  expandSnippet,
  hasSnippetPlaceholders,
  isTemplate,
  libraryItemActions,
  librarySearchTerms,
  linkDirectKeywords,
  linkFallbacks,
  linkIdFromScopeId,
  linkInlineScopes,
  linkScopeId,
  linkScopeTriggers,
  parseLibrary,
  scopedLinkQuery,
  snippetPreview,
  websiteUrl,
  type LibraryItem,
  type LibraryKind,
} from './library';
import { runQuickLibraryStorageOp } from '../../shared/quick-notes-migration';
import { LibrarySettings, type Library } from './settings';

const KEY = 'maka.quick-library.items';
const snippetKeywords = () =>
  localizedKeywords(['snippet', 'snippets'], 'launcher.keywords.snippet');
const linkKeywords = () => localizedKeywords(['link', 'links'], 'launcher.keywords.link');

function createLibrary(): Library {
  const items = signal<readonly LibraryItem[] | null>(null);
  const failure = signal<unknown>(null);
  let settled: readonly LibraryItem[] = [];
  const pendingEdit = createPendingEditQueue();
  runQuickLibraryStorageOp(() => Storage.getItem(KEY)).then(
    (stored) => {
      try {
        settled = parseLibrary(stored);
        items.set(settled);
      } catch (reason) {
        failure.set(reason);
      }
    },
    (reason) => failure.set(reason),
  );
  return {
    items,
    failure,
    requestEdit: pendingEdit.request,
    takePendingEdit: pendingEdit.take,
    save(next, report) {
      const previous = items() ?? [];
      const owned = next.filter((entry) => entry.kind === 'link' || entry.kind === 'snippet');
      items.set(owned);
      let refused = false;
      void runQuickLibraryStorageOp(async () => {
        const stored = await Storage.getItem(KEY);
        let unmigratedNotes: unknown[] = [];
        if (stored !== null) {
          const parsed: unknown = JSON.parse(stored);
          if (Array.isArray(parsed)) {
            unmigratedNotes = parsed.filter(
              (entry) =>
                typeof entry === 'object' &&
                entry !== null &&
                (entry as { kind?: unknown }).kind === 'note',
            );
          }
        }
        // A queued edit may still include unchanged rows from a refused save.
        // Keep its own edits, but take those rows from the last accepted snapshot.
        let nextItems = owned;
        if (previous !== settled) {
          const unchanged = new Set(previous);
          const saved = new Map(settled.map((item) => [item.id, item]));
          nextItems = owned.flatMap((item) =>
            unchanged.has(item) ? (saved.get(item.id) ?? []) : item,
          );
          // A refused edit may have temporarily freed an alias in the optimistic list.
          for (const item of owned) {
            if (unchanged.has(item) || !item.alias) continue;
            const problem = draftProblem(item, nextItems);
            if (problem?.key !== 'Used by {title}') continue;
            refused = items() === owned;
            if (refused) items.set(settled);
            throw new Error(tr(problem.key, problem.values));
          }
        }
        try {
          await Storage.setItem(KEY, JSON.stringify([...nextItems, ...unmigratedNotes]));
          failure.set(null);
        } catch (reason) {
          // NSH rejects quota before mutation. A flush error happens after it.
          if (
            typeof reason === 'object' &&
            reason !== null &&
            'code' in reason &&
            reason.code === 'ERR_NSH_QUOTA_EXCEEDED'
          ) {
            nextItems = parseLibrary(stored);
            refused = items() === owned;
          }
          throw reason;
        } finally {
          settled = nextItems;
          if (items() === owned && owned !== settled) items.set(settled);
        }
      }).catch((reason) => {
        failure.set(reason);
        report?.(reason, refused);
      });
    },
  };
}

function entry(kind: LibraryKind): QuickEntry {
  switch (kind) {
    case 'link':
      return { id: 'links', title: tr('Quick Links'), icon: 'link', keywords: linkKeywords() };
    case 'snippet':
      return {
        id: 'snippets',
        title: tr('Text Snippets'),
        icon: 'snippet',
        keywords: snippetKeywords(),
      };
  }
}

function LibraryTool(props: { input: QuickToolInput; library: Library; kind: LibraryKind }) {
  const { input, library, kind } = props;
  const open = (url: string) => {
    const safe = websiteUrl(url);
    if (safe === null) {
      input.report(new Error(tr('The link could not be opened')));
      return;
    }
    void openUrl(safe).then(({ opened }) => {
      if (opened) input.close();
      else input.report(new Error(tr('The link could not be opened')));
    }, input.report);
  };
  const copyAndClose = async (text: string) => {
    try {
      if ((await Clipboard.writeText(text)) === 'failed') {
        input.report(new Error(tr('Could not copy to the clipboard.')));
        return;
      }
      input.close();
    } catch (reason) {
      input.report(reason);
    }
  };
  const copySnippet = (value: string) => {
    void expandSnippet(value, { clipboard: () => Clipboard.readText() }).then(
      copyAndClose,
      input.report,
    );
  };
  const editItem = (item: LibraryItem) => {
    const clear = library.requestEdit(item.id, kind);
    try {
      input.openSettings();
    } catch (reason) {
      clear();
      input.report(reason);
      return;
    }
    queueMicrotask(clear);
  };
  const deleteItem = (item: LibraryItem) => {
    const current = library.items();
    if (!current) return;
    library.save(
      current.filter((other) => other.id !== item.id),
      input.report,
    );
  };
  const itemActions = (item: LibraryItem, expandedUrl?: string) => async () =>
    libraryItemActions(item, {
      expandedUrl,
      labels: {
        copyUrl: tr('Copy URL'),
        copyRawTemplate: tr('Copy raw template'),
        edit: tr('Edit'),
        remove: tr('Delete'),
        confirmDelete: tr('Delete “{title}”?', { title: item.name }),
      },
      handlers: {
        copyUrl: (url) => void copyAndClose(url),
        copyRaw: (raw) => void copyAndClose(raw),
        onEdit: editItem,
        onDelete: deleteItem,
      },
    });
  const activeLinkItem = computed((): LibraryItem | null => {
    if (kind !== 'link') return null;
    const id = linkIdFromScopeId(input.activeEntry());
    if (id === null) return null;
    const found = library.items()?.find((item) => item.id === id && isTemplate(item));
    return found && websiteUrl(found.value) !== null ? found : null;
  });
  const items = computed((): QuickItem[] => {
    const all = library.items();
    if (!all) return [];
    const activeTarget = activeLinkItem();
    if (activeTarget !== null) {
      const term = scopedLinkQuery(activeTarget, input.query());
      if (!term) return [];
      const expanded = expandSafeLink(activeTarget.value, term);
      if (expanded === null) return [];
      return [
        {
          id: activeTarget.id,
          title: `${activeTarget.name}: ${term}`,
          detail: compactLinkPreview(expanded),
          icon: 'link',
          source: tr('Search engine'),
          action: tr('Search'),
          match: 0,
          remembered: true,
          actions: itemActions(activeTarget, expanded),
          run: () => open(expanded),
        },
      ];
    }
    const own = all.filter((item) => item.kind === kind);
    const query = input.query();
    const command = entry(kind);
    const scoped = afterKeyword(query, command.keywords);
    const matches = search(own, query, command.keywords, (item) => librarySearchTerms(item), true);
    const rows = matches.map(({ item, match }): QuickItem => {
      const engine = isTemplate(item);
      const trigger = engine ? linkScopeTriggers(item).triggers[0] : undefined;
      return {
        id: item.id,
        title: item.name,
        detail:
          kind === 'link' ? compactLinkPreview(item.value) : compactSnippetPreview(item.value),
        badge: trigger,
        match,
        remembered: true,
        icon: command.icon,
        source: engine ? tr('Search engine') : command.title,
        action:
          kind === 'snippet'
            ? hasSnippetPlaceholders(item.value)
              ? tr('Copy expanded')
              : tr('Copy and close')
            : engine
              ? tr('Search')
              : tr('Open'),
        actions: itemActions(item),
        run: () => {
          if (kind === 'snippet') copySnippet(item.value);
          else if (engine) input.enter(linkScopeId(item.id), '');
          else open(item.value);
        },
      };
    });
    if (kind === 'link') {
      for (const item of own.filter(isTemplate)) {
        const text = afterKeyword(scoped ?? query, linkDirectKeywords(item));
        if (!text) continue;
        const expanded = expandSafeLink(item.value, text);
        if (expanded === null) continue;
        rows.unshift({
          id: item.id,
          title: item.name + ': ' + text,
          detail: compactLinkPreview(expanded),
          icon: 'link',
          source: tr('Search engine'),
          action: tr('Open'),
          match: 0,
          remembered: true,
          actions: itemActions(item, expanded),
          run: () => open(expanded),
        });
      }
    }
    return rows;
  });
  input.attach({
    items,
    entries: () => [entry(kind)],
    ...(kind === 'link'
      ? {
          scopes: () => linkInlineScopes(library.items() ?? []),
          emptyMessage: () => {
            const target = activeLinkItem();
            return target ? tr('Type a query to search {name}', { name: target.name }) : '';
          },
          fallbacks: (query: string) =>
            linkFallbacks(library.items() ?? [], query, open, linkKeywords()),
        }
      : {
          preview: (id: string) => {
            const item = library.items()?.find((other) => other.id === id && other.kind === kind);
            return item
              ? snippetPreview(item.value, {
                  preview: tr('Preview'),
                  placeholders: tr('Placeholders'),
                })
              : undefined;
          },
        }),
  });
  return null;
}

export const activate: UiModule<JSX.Element>['activate'] = () => {
  const library = createLibrary();
  const tool = (kind: LibraryKind) => ({
    kind: 'view' as const,
    contract: quickToolView.id,
    render: ({ input }: UiEmbeddedViewProps<QuickToolInput, JSX.Element>) => (
      <LibraryTool input={input} library={library} kind={kind} />
    ),
  });
  const settings = (kind: LibraryKind) => ({
    kind: 'settings' as const,
    render: ({ input }: UiViewProps<JSX.Element>) => (
      <LibrarySettings
        input={input as SettingsPageInput | undefined}
        library={library}
        kind={kind}
      />
    ),
  });
  return {
    exports: {
      links: tool('link'),
      snippets: tool('snippet'),
      linksSettings: settings('link'),
      snippetsSettings: settings('snippet'),
    },
  };
};
