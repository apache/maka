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
import { localizedKeywords, tr } from '../../../products/maka/workbench/app/locale';
import { afterKeyword, search } from '../../shared/quick-search';
import {
  compactLinkPreview,
  expandSafeLink,
  isTemplate,
  librarySearchTerms,
  linkFallbacks,
  linkIdFromScopeId,
  linkInlineScopes,
  linkScopeId,
  linkScopeTriggers,
  parseLibrary,
  scopedLinkQuery,
  websiteUrl,
  type LibraryItem,
  type LibraryKind,
} from './library';
import { runQuickLibraryStorageOp } from '../../../products/maka/workbench/app/quick-notes-migration';
import { LibrarySettings, type Library } from './settings';

const KEY = 'maka.quick-library.items';
const snippetKeywords = () =>
  localizedKeywords(['snippet', 'snippets'], 'launcher.keywords.snippet');
const linkKeywords = () => localizedKeywords(['link', 'links'], 'launcher.keywords.link');

function createLibrary(): Library {
  const items = signal<readonly LibraryItem[] | null>(null);
  const failure = signal<unknown>(null);
  runQuickLibraryStorageOp(() => Storage.getItem(KEY)).then(
    (stored) => {
      try {
        items.set(parseLibrary(stored));
      } catch (reason) {
        failure.set(reason);
      }
    },
    (reason) => failure.set(reason),
  );
  return {
    items,
    failure,
    save(next) {
      const owned = next.filter((entry) => entry.kind === 'link' || entry.kind === 'snippet');
      items.set(owned);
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
        await Storage.setItem(KEY, JSON.stringify([...owned, ...unmigratedNotes]));
      }).catch((reason) => failure.set(reason));
    },
  };
}

const preview = (value: string) => value.replace(/\s+/g, ' ').slice(0, 120);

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
        detail: kind === 'link' ? compactLinkPreview(item.value) : preview(item.value),
        badge: trigger,
        match,
        remembered: true,
        icon: command.icon,
        source: engine ? tr('Search engine') : command.title,
        action: kind === 'snippet' ? tr('Copy and close') : engine ? tr('Search') : tr('Open'),
        run: () => {
          if (kind === 'snippet')
            void Clipboard.writeText(item.value).then(input.close, input.report);
          else if (engine) input.enter(linkScopeId(item.id), '');
          else open(item.value);
        },
      };
    });
    if (kind === 'link') {
      for (const item of own.filter(isTemplate)) {
        const keywords = [item.name, ...linkScopeTriggers(item).triggers];
        const text = afterKeyword(scoped ?? query, keywords);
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
            return item ? { text: item.value, fields: [] } : undefined;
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
