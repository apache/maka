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

import { SettingsAnchor } from '../../../products/maka/workbench/app/SettingsAnchor';
import { cleanup, effect, host, platform, signal, Storage } from 'nsh';
import type { ApplicationHost } from 'maka/host';
import {
  SettingsBody,
  SettingsSection,
  SettingsButton,
  SettingsRow,
  SettingsSwitch,
  SettingsProblem,
} from '../../../products/maka/workbench/app/SettingsPage';
import { tr } from '../../../products/maka/workbench/app/locale';
import { errorText, renderText } from '../../../products/maka/workbench/app/text';

const KEY = 'maka.file-search.roots';
export function createScopes(app: ApplicationHost) {
  const roots = signal<string[] | null>(null);
  const failure = signal<unknown>(null);
  const personal = signal<string[]>([]);
  let savedRaw: string | null = null;
  let savedRoots: string[] = [];
  const pending: ((paths: string[]) => string[])[] = [];
  Promise.all([Storage.getItem(KEY), app.fileSearchFolders()])
    .then(([raw, folders]) => {
      personal.set(folders);
      const saved: unknown = raw === null ? folders : JSON.parse(raw);
      if (!Array.isArray(saved) || !saved.every((p) => typeof p === 'string'))
        throw Error('Invalid file search folders');
      savedRaw = raw;
      savedRoots = [...new Set<string>(saved)];
      roots.set(savedRoots);
    })
    .catch((reason) => failure.set(reason));
  let saving = Promise.resolve();
  return {
    roots,
    personal,
    failure,
    toggle(path: string) {
      const current = roots();
      if (!current) return;
      const include = !current.includes(path);
      const apply = (paths: string[]) => {
        if (!include) return paths.filter((entry) => entry !== path);
        return paths.includes(path) ? paths : [...paths, path];
      };
      pending.push(apply);
      roots.set(apply(current));
      saving = saving.then(async () => {
        const next = apply(savedRoots);
        const value = JSON.stringify(next);
        pending.shift();
        try {
          await Storage.setItem(KEY, value);
          savedRaw = value;
          savedRoots = next;
          failure.set(null);
        } catch (reason) {
          roots.set(pending.reduce((paths, change) => change(paths), savedRoots));
          failure.set(reason);
          // NSH may update memory before the flush fails. Do not undo a newer value.
          try {
            if (savedRaw !== value && (await Storage.getItem(KEY)) === value) {
              if (savedRaw === null) await Storage.removeItem(KEY);
              else await Storage.setItem(KEY, savedRaw);
            }
          } catch (rollback) {
            failure.set(new AggregateError([reason, rollback], 'Folder save and rollback failed'));
          }
        }
      });
    },
  };
}

export function statusLabel(state: string) {
  switch (state) {
    case 'ready':
      return tr('Indexed');
    case 'indexing':
      return tr('Indexing…');
    case 'denied':
      return tr('Folder access required');
    case 'partial':
      return tr('Some subfolders could not be read');
    case 'missing':
      return tr('Folder missing or volume disconnected');
    default:
      return tr('Folder unavailable');
  }
}

export function ScopeSettings(props: {
  settings: ReturnType<typeof createScopes>;
  app: ApplicationHost;
}) {
  const { settings } = props;
  const result = signal<Awaited<ReturnType<ApplicationHost['scopedFileSearch']>> | null>(null);
  const choosing = signal(false);
  const searchFailure = signal<unknown>(null);
  const chooserFailure = signal<unknown>(null);
  const problem = () => settings.failure() ?? searchFailure() ?? chooserFailure();
  effect(() => {
    const roots = settings.roots();
    if (!roots) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    async function refresh() {
      try {
        const next = await props.app.scopedFileSearch('', roots!);
        if (active) {
          result.set(next);
          searchFailure.set(null);
        }
      } catch (reason) {
        if (active) searchFailure.set(reason);
      }
      if (active) timer = setTimeout(refresh, 2000);
    }
    void refresh();
    cleanup(() => {
      active = false;
      clearTimeout(timer);
    });
  });
  const choose = async () => {
    choosing.set(true);
    try {
      const path: string | null = await host.call('workspace.chooseFolder', {}, { timeout: 0 });
      chooserFailure.set(null);
      if (path && !settings.roots()?.includes(path)) settings.toggle(path);
    } catch (reason) {
      chooserFailure.set(reason);
    } finally {
      choosing.set(false);
    }
  };
  const status = (path: string) => {
    const row = result()?.scopes.find((item) => item.root === path);
    return settings.roots()?.includes(path) && row ? statusLabel(row.state) : undefined;
  };
  const choices = () => [
    ...new Set([...settings.personal(), ...(result()?.volumes ?? []), ...(settings.roots() ?? [])]),
  ];
  return (
    <SettingsBody>
      <SettingsAnchor id="search-folders">
        <SettingsSection
          title={tr('Search folders')}
          note={
            platform.os === 'windows'
              ? undefined
              : tr('Search includes subfolders. Select a mounted volume or add a folder.')
          }
        >
          <Each of={choices()} key={(path: string) => path}>
            {(entry) => (
              <SettingsSwitch
                label={entry() === '~' ? tr('Other personal files') : entry()}
                status={status(entry())}
                checked={settings.roots()?.includes(entry()) ?? false}
                disabled={settings.roots() === null}
                onPress={() => settings.toggle(entry())}
              />
            )}
          </Each>
          <SettingsAnchor id="add-a-search-folder">
            <SettingsRow
              label={tr('Add a search folder')}
              trailing={
                <SettingsButton
                  label={tr('Choose…')}
                  disabled={choosing() || settings.roots() === null}
                  onPress={() => void choose()}
                />
              }
            />
          </SettingsAnchor>
        </SettingsSection>
      </SettingsAnchor>
      <If when={problem() !== null}>
        <SettingsProblem
          message={renderText(errorText(problem(), 'Could not load or save file search settings.'))}
        />
      </If>
    </SettingsBody>
  );
}
