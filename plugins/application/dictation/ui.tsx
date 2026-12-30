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

import { cleanup, signal, type JSX } from 'nsh';
import type {
  UiEmbeddedViewProps,
  UiModule,
  UiViewProps,
} from '../../../packages/plugin-sdk/src/workbench.js';
import {
  quickToolView,
  type QuickToolInput,
  type SettingsPageInput,
} from '../../../packages/plugin-sdk/src/workbench-views.js';
import { ConnectionSettings } from '../../../products/maka/workbench/app/ConnectionSettings';
import {
  createDictationDraft,
  DictationSettings,
} from '../../../products/maka/workbench/app/DictationSettings';
import {
  dictationPreferences as preferences,
  supportsDictation,
} from '../../../products/maka/workbench/app/dictationPreferences';
import { createHost, uiHost } from '../../../products/maka/workbench/app/host';
import { SettingsSkeleton } from '../../../products/maka/workbench/app/Loading';
import { localizedKeywords, tr } from '../../../products/maka/workbench/app/locale';
import { SettingsBody, SettingsProblem } from '../../../products/maka/workbench/app/SettingsPage';
import { createModelSettings } from '../../../products/maka/workbench/app/settings';
import { createSettingsOperations } from '../../../products/maka/workbench/app/settingsOperations';

function Tool({ input }: UiEmbeddedViewProps<QuickToolInput, JSX.Element>) {
  input.attach({
    dictation: true,
    entries: () => [
      {
        id: 'start',
        title: tr('Start dictation'),
        icon: 'mic',
        keywords: localizedKeywords(
          ['dictate', 'dictation', 'voice'],
          'launcher.keywords.dictation',
        ),
        run: input.startDictation,
      },
    ],
    items: () => [],
  });
  return null;
}

function Preferences(props: UiViewProps<JSX.Element>) {
  const input = props.input as SettingsPageInput | undefined;
  const draft = createDictationDraft();
  const adding = signal(false);
  const addLoading = signal(false);
  const addError = signal('');
  let addGeneration = 0;
  const host = createHost(uiHost);
  const operations = createSettingsOperations(host);
  operations.startPendingRecovery();
  const finishAdding = (refreshAfter = true) => {
    addGeneration += 1;
    adding.set(false);
    addLoading.set(false);
    addError.set('');
    form.deactivate();
    if (refreshAfter) {
      void preferences.refresh({ force: true }).catch(() => {});
    }
  };
  const form = createModelSettings(host, operations, adding, undefined, undefined, (id) => {
    finishAdding(false);
    void (async () => {
      try {
        await preferences.refresh({ force: true });
        await preferences.selectConnection(id);
      } catch {
        // preferences.refresh/selectConnection already records error state.
      }
    })();
    return true;
  });

  const openAddConnection = async () => {
    const gen = ++addGeneration;
    addError.set('');
    adding.set(false);
    form.reset();
    adding.set(true);
    addLoading.set(true);
    try {
      await form.loadConnections();
      if (gen !== addGeneration || !adding()) return;
      if (form.revision() === null) {
        addError.set(
          form.error() || tr('Refresh the connection catalog before creating a connection.'),
        );
        return;
      }
      form.newConnection();
    } catch (reason) {
      if (gen !== addGeneration || !adding()) return;
      addError.set(reason instanceof Error ? reason.message : String(reason));
    } finally {
      if (gen === addGeneration) addLoading.set(false);
    }
  };

  const parent = input?.settings;
  if (parent) {
    cleanup(
      parent.attach({
        title: () => (adding() ? tr('Add connection') : tr('Dictation')),
        nested: () => adding(),
        navigation: () =>
          adding()
            ? form.page() === 'connections'
              ? 'add-connection-loading'
              : form.navigation()
            : draft.confirm.asking()
              ? 'discard'
              : 'dictation',
        busy: () => operations.navigationBusy() || preferences.busy(),
        leave: (next) => {
          if (adding()) {
            if (form.page() === 'connections') {
              finishAdding();
              next();
              return;
            }
            form.leave(() => {
              finishAdding();
              next();
            });
            return;
          }
          draft.confirm.leave(next);
        },
        back: () => {
          if (adding()) {
            if (form.page() === 'connections') {
              finishAdding();
              return false;
            }
            if (
              form.discardTarget() ||
              form.confirmation() ||
              form.page() === 'connection' ||
              form.page() === 'advanced' ||
              form.page() === 'model'
            ) {
              return form.back();
            }
            form.leave(finishAdding);
            return false;
          }
          return !draft.confirm.back();
        },
      }),
    );
  }

  cleanup(() => {
    addGeneration += 1;
    draft.confirm.clear();
    form.deactivate();
  });

  return (
    <If
      when={adding()}
      else={
        <DictationSettings
          draft={draft}
          operations={operations}
          addConnection={() => void openAddConnection()}
        />
      }
    >
      <If
        when={form.page() !== 'connections'}
        else={
          <SettingsBody>
            <If when={addLoading()}>
              <SettingsSkeleton rows={4} />
            </If>
            <If when={!addLoading() && !!addError()}>
              <SettingsProblem message={addError()} retry={() => void openAddConnection()} />
            </If>
          </SettingsBody>
        }
      >
        <ConnectionSettings owner={form} />
      </If>
    </If>
  );
}

export const activate: UiModule<JSX.Element>['activate'] = () => {
  const supported = supportsDictation();
  return {
    exports: {
      tool: {
        kind: 'view',
        contract: quickToolView.id,
        render: (props: UiEmbeddedViewProps<QuickToolInput, JSX.Element>) =>
          supported ? <Tool {...props} /> : null,
      },
      preferences: {
        kind: 'settings',
        render: (props: UiViewProps<JSX.Element>) =>
          supported ? <Preferences {...props} /> : null,
      },
    },
  };
};
