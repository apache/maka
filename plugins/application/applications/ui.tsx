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

import { Clipboard, cleanup, computed, effect, platform, signal, type JSX } from 'nsh';
import type { ApplicationHost } from 'maka/host';
import type {
  UiEmbeddedViewProps,
  UiModule,
  UiToolkit,
} from '../../../packages/plugin-sdk/src/workbench.js';
import {
  quickToolView,
  type QuickAction,
  type QuickItem,
  type QuickToolInput,
} from '../../../packages/plugin-sdk/src/workbench-views.js';
import { localizedKeywords, tr } from '../../../products/maka/workbench/app/locale';
import { errorMessage } from '../../../products/maka/workbench/app/text';
import { search } from '../../shared/quick-search';
import {
  applicationDisplayName,
  applicationListsEqual,
  applicationSearchTerms,
  macApplicationTrashDescriptor,
} from './applications';

const APPLICATION_REFRESH_TTL_MS = 15_000;

const keywords = () =>
  localizedKeywords(['app', 'apps', 'Search applications'], 'launcher.keywords.applications');

function useApplicationList<T>(
  input: QuickToolInput,
  load: () => Promise<readonly T[]>,
  sameItem: (a: T, b: T) => boolean,
) {
  const installed = signal<readonly T[]>([]);
  let alive = true;
  let inFlight = false;
  let forcePending = false;
  let mutationVersion = 0;
  let lastLoadedAt: number | null = null;

  const refresh = (force = false) => {
    if (!alive) return;
    if (inFlight) {
      if (force) forcePending = true;
      return;
    }
    if (
      !force &&
      lastLoadedAt !== null &&
      performance.now() - lastLoadedAt < APPLICATION_REFRESH_TTL_MS
    ) {
      return;
    }
    inFlight = true;
    const startVersion = mutationVersion;
    void load().then(
      (next) => {
        inFlight = false;
        if (!alive) return;
        if (startVersion !== mutationVersion) {
          forcePending = false;
          refresh(true);
          return;
        }
        lastLoadedAt = performance.now();
        if (!applicationListsEqual(installed(), next, sameItem)) {
          installed.set(next);
        }
        if (forcePending) {
          forcePending = false;
          refresh(true);
        }
      },
      (error) => {
        inFlight = false;
        if (!alive) return;
        if (startVersion !== mutationVersion) {
          forcePending = false;
          refresh(true);
          return;
        }
        forcePending = false;
        input.report(error);
      },
    );
  };

  const remove = (predicate: (item: T) => boolean) => {
    mutationVersion += 1;
    lastLoadedAt = null;
    installed.set(installed().filter((item) => !predicate(item)));
  };

  cleanup(() => {
    alive = false;
  });
  refresh();
  effect(() => {
    if (input.visible()) refresh();
  });
  return { items: installed, remove, refresh };
}

function applicationIcons(host: ApplicationHost) {
  const icons = new Map<string, () => string | undefined>();
  return (id: string) => {
    let icon = icons.get(id);
    if (!icon) {
      const loaded = signal<string | undefined>(undefined);
      icon = loaded;
      icons.set(id, icon);
      host.applicationIcon(id).then(loaded.set, () => loaded.set(undefined));
    }
    return icon();
  };
}

function runningActions(
  name: string,
  visibility: 'hide' | 'minimize',
  invoke: (action: 'hide' | 'minimize' | 'quit' | 'forceQuit' | 'restart') => void,
): QuickAction[] {
  return [
    {
      title: visibility === 'hide' ? tr('Hide application') : tr('Minimize application'),
      icon: 'minus',
      startsGroup: true,
      run: () => invoke(visibility),
    },
    { title: tr('Restart application'), icon: 'refresh', run: () => invoke('restart') },
    { title: tr('Quit application'), icon: 'close', run: () => invoke('quit') },
    {
      title: tr('Force quit application'),
      icon: 'stop',
      confirm: tr('Force quit {app}? Unsaved changes may be lost.', { app: name }),
      run: () => invoke('forceQuit'),
    },
  ];
}

function macItems(input: QuickToolInput, host: ApplicationHost, ui?: UiToolkit<JSX.Element>) {
  const list = useApplicationList(
    input,
    () => host.installedApplications(),
    (a, b) =>
      a.path === b.path &&
      (a.localizedName ?? null) === (b.localizedName ?? null) &&
      a.removable === b.removable,
  );
  const trashing = signal<ReadonlySet<string>>(new Set());
  const setTrashing = (path: string, busy: boolean) => {
    const next = new Set(trashing());
    if (busy) next.add(path);
    else next.delete(path);
    trashing.set(next);
  };
  const iconOf = applicationIcons(host);
  return computed(() =>
    search(list.items(), input.query(), keywords(), applicationSearchTerms, true).map(
      ({ item: app, match }): QuickItem => {
        const title = applicationDisplayName(app);
        const busy = trashing().has(app.path);
        return {
          id: app.path,
          title,
          detail: busy ? tr('Moving to Trash…') : undefined,
          icon: 'app',
          image: () => iconOf(app.path),
          source: tr('Application'),
          action: tr('Open'),
          async actions(): Promise<readonly QuickAction[]> {
            const pid = await host.applicationInstance(app.path);
            const run = (task: Promise<unknown>) => void task.then(input.close, input.report);
            const trash = trashing().has(app.path)
              ? null
              : macApplicationTrashDescriptor(app, pid != null, tr);
            return [
              {
                title: tr('Reveal in Finder'),
                icon: 'folder',
                run: () => run(host.applicationAction(app.path, 0, 'reveal')),
              },
              {
                title: tr('Copy application path'),
                icon: 'copy',
                run: () => run(Clipboard.writeText(app.path)),
              },
              ...(pid == null
                ? []
                : runningActions(title, 'hide', (action) =>
                    run(host.applicationAction(app.path, pid, action)),
                  )),
              ...(trash === null
                ? []
                : [
                    {
                      title: trash.title,
                      icon: 'trash' as const,
                      startsGroup: true,
                      confirm: trash.confirm,
                      run: () => {
                        if (trashing().has(app.path)) return;
                        setTrashing(app.path, true);
                        // Dismiss the launcher when quitting a running app so any unsaved-document
                        // save sheet from the target app is not obscured during the terminate wait.
                        if (pid != null) input.close();
                        void host
                          .applicationAction(app.path, pid ?? 0, 'trash')
                          .then(
                            () => {
                              list.remove((entry) => entry.path === app.path);
                              list.refresh(true);
                            },
                            (error) => {
                              if (input.visible() || !ui) {
                                input.report(error);
                              } else {
                                ui.toast({
                                  tone: 'danger',
                                  title: tr('Move to Trash'),
                                  message: errorMessage(error).trim() || title,
                                });
                              }
                            },
                          )
                          .finally(() => setTrashing(app.path, false));
                      },
                    },
                  ]),
            ];
          },
          match,
          remembered: true,
          run: () => void host.openLocalPath(app.path).then(input.close, input.report),
        };
      },
    ),
  );
}

function windowsItems(input: QuickToolInput, host: ApplicationHost) {
  const list = useApplicationList(
    input,
    () => host.startMenuApplications(),
    (a, b) => a.id === b.id && a.name === b.name,
  );
  const iconOf = applicationIcons(host);
  return computed(() =>
    search(list.items(), input.query(), keywords(), (app) => [app.name], true).map(
      ({ item, match }): QuickItem => ({
        id: item.id,
        title: item.name,
        icon: 'app',
        image: () => iconOf(item.id),
        source: tr('Application'),
        action: tr('Open'),
        async actions(): Promise<readonly QuickAction[]> {
          const { path, instance } = await host.startMenuActions(item.id);
          const run = (task: Promise<unknown>) => void task.then(input.close, input.report);
          return [
            {
              title: tr('Show in File Explorer'),
              icon: 'folder',
              run: () => run(host.startMenuAction(item.id, 'reveal', null)),
            },
            {
              title: path ? tr('Copy application path') : tr('Copy application ID'),
              icon: 'copy',
              run: () => run(Clipboard.writeText(path ?? item.id)),
            },
            ...(instance == null
              ? []
              : runningActions(item.name, 'minimize', (action) =>
                  run(host.startMenuAction(item.id, action, instance)),
                )),
          ];
        },
        match,
        remembered: true,
        run: () => void host.openStartMenuApplication(item.id).then(input.close, input.report),
      }),
    ),
  );
}

function Applications(props: {
  input: QuickToolInput;
  host: ApplicationHost;
  ui?: UiToolkit<JSX.Element>;
}) {
  const { input, host, ui } = props;
  const items = platform.os === 'windows' ? windowsItems(input, host) : macItems(input, host, ui);
  input.attach({
    items,
    entries: () => [{ id: 'search', title: tr('Applications'), icon: 'app', keywords: keywords() }],
  });
  return null;
}

export const activate: UiModule<JSX.Element>['activate'] = (context) => {
  return {
    exports: {
      tool: {
        kind: 'view',
        contract: quickToolView.id,
        render: ({ input }: UiEmbeddedViewProps<QuickToolInput, JSX.Element>) =>
          platform.os === 'macos' || platform.os === 'windows' ? (
            <Applications
              input={input}
              host={context.application as ApplicationHost}
              ui={context.ui}
            />
          ) : null,
      },
    },
  };
};
