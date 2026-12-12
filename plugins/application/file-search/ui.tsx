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

import { Clipboard, cleanup, effect, platform, signal, type JSX } from 'nsh';
import type { ApplicationHost } from 'maka/host';
import type { UiEmbeddedViewProps, UiModule } from '../../../packages/plugin-sdk/src/workbench.js';
import {
  quickToolView,
  type QuickItem,
  type QuickToolInput,
} from '../../../packages/plugin-sdk/src/workbench-views.js';
import { localizedKeywords, tr } from '../../../products/maka/workbench/app/locale';
import { UiError } from '../../../products/maka/workbench/app/text';
import { createScopes, ScopeSettings, statusLabel } from './settings';
import { fileTrashDescriptor, isSameOrChildPath, pathLabel, supportsFileSearch } from './paths';
import { afterKeyword } from '../../shared/quick-search';

const keywords = () => localizedKeywords(['f', 'file'], 'launcher.keywords.file_search');
const SETTLE_MS = 200;

function FileSearch(props: {
  input: QuickToolInput;
  host: ApplicationHost;
  settings: ReturnType<typeof createScopes>;
}) {
  const { input, host } = props;
  const found = signal<readonly string[]>([]);
  const hint = signal('');
  const trashing = signal<ReadonlySet<string>>(new Set());
  const setTrashing = (path: string, busy: boolean) => {
    const next = new Set(trashing());
    if (busy) next.add(path);
    else next.delete(path);
    trashing.set(next);
  };
  let refreshCurrent: (() => void) | null = null;
  effect(() => {
    const text = afterKeyword(input.query(), keywords());
    const roots = props.settings.roots();
    found.set([]);
    hint.set('');
    refreshCurrent = null;
    if (!text || roots === null) return;
    if (!roots.length) {
      hint.set(tr('Choose a search folder in Settings.'));
      return;
    }
    let current = true;
    let searchTicket = 0;
    let timer = setTimeout(refresh, SETTLE_MS);
    async function refresh() {
      const ticket = ++searchTicket;
      try {
        const result = await host.scopedFileSearch(text!, roots!);
        if (!current || ticket !== searchTicket) return;
        found.set(result.paths);
        const pending = result.scopes.some((scope) => scope.state === 'indexing');
        const problem = result.scopes.find((scope) => scope.state !== 'ready');
        hint.set(problem ? statusLabel(problem.state) + ' · ' + problem.root : '');
        if (pending) timer = setTimeout(refresh, 700);
      } catch (reason) {
        if (current && ticket === searchTicket) input.report(reason);
      }
    }
    refreshCurrent = () => {
      clearTimeout(timer);
      void refresh();
    };
    cleanup(() => {
      current = false;
      refreshCurrent = null;
      clearTimeout(timer);
    });
  });
  input.attach({
    emptyMessage: () => hint(),
    items: () =>
      found().map((path): QuickItem => {
        const label = pathLabel(path, platform.os);
        const busy = trashing().has(path);
        return {
          id: path,
          title: label.title,
          detail: busy ? tr('Moving to Trash…') : label.detail,
          icon: 'file',
          source: tr('File'),
          action: tr('Open'),
          match: 0,
          run: () => void host.openLocalPath(path).then(input.close, input.report),
          actions: () => {
            const trash = trashing().has(path) ? null : fileTrashDescriptor(path, platform.os, tr);
            return Promise.resolve([
              {
                icon: 'folder',
                title:
                  platform.os === 'windows' ? tr('Show in File Explorer') : tr('Reveal in Finder'),
                run: () => void host.revealLocalPath(path).then(input.close, input.report),
              },
              {
                icon: 'copy',
                title: tr('Copy path'),
                run: () =>
                  void Clipboard.writeText(path).then(
                    (result) =>
                      result === 'failed'
                        ? input.report(new UiError('Could not copy to the clipboard.'))
                        : input.close(),
                    input.report,
                  ),
              },
              ...(trash === null
                ? []
                : [
                    {
                      icon: 'trash' as const,
                      startsGroup: true,
                      title: trash.title,
                      confirm: trash.confirm,
                      run: () => {
                        if (trashing().has(path)) return;
                        setTrashing(path, true);
                        void host
                          .trashLocalPath(path)
                          .then(
                            () => {
                              found.set(
                                found().filter(
                                  (entry) => !isSameOrChildPath(entry, path, platform.os),
                                ),
                              );
                              refreshCurrent?.();
                            },
                            (error) => input.report(error),
                          )
                          .finally(() => setTrashing(path, false));
                      },
                    },
                  ]),
            ]);
          },
        };
      }),
    entries: () => [
      { id: 'search', title: tr('Search files'), icon: 'file', keywords: keywords() },
    ],
  });
  return null;
}

export const activate: UiModule<JSX.Element>['activate'] = (context) => {
  const host = context.application as ApplicationHost;
  const settings = supportsFileSearch(platform.os) ? createScopes(host) : null;
  return {
    exports: {
      preferences: {
        kind: 'settings',
        render: () => (settings ? <ScopeSettings settings={settings} app={host} /> : null),
      },
      tool: {
        kind: 'view',
        contract: quickToolView.id,
        render: ({ input }: UiEmbeddedViewProps<QuickToolInput, JSX.Element>) =>
          settings ? <FileSearch input={input} host={host} settings={settings} /> : null,
      },
    },
  };
};
