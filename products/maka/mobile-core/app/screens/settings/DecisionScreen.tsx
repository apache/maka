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

import { computed, effect, signal, untracked } from 'nsh';
import type {
  DecisionsSettings,
  DecisionsSnapshot,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import { activeHostInfo, hostById, savedHosts } from '../../state/hostPool';
import { tr } from '../../locale';
import { fitsComputerSubtitle } from './ComputerContext';
import { duplicateHostIds } from './hostDisplay';
import { GroupRow, InsetGroup } from '../../ui';
import { LocalizedSettingsError, settingsRpc, settingsWork } from '../../state/settings/rpc';
import { Presence } from 'nsh/base';
import {
  DECISION_PROTOCOL_PRESETS,
  selectProtocol,
  updatedDecision,
} from '../../state/settings/decisions';
import {
  SettingsForm,
  SettingSwitch,
  SettingField,
  SettingChoice,
  confirmSettingAction,
  type SettingsPageProps,
} from './SettingsForm';

export function DecisionScreen(props: SettingsPageProps) {
  const generation = computed(() => {
    const host = activeHostInfo(props.rootId);
    return host?.endpoints.includes('decisions_api') ? host.generation : undefined;
  });
  const computer = computed(() => {
    const name = hostById(props.rootId)?.hostName || props.rootId;
    const id = duplicateHostIds(savedHosts()).get(props.rootId);
    return id ? name + ' · ' + id : name;
  });
  const computerLabel = () => tr('Computer: {name}', { name: computer() });
  const active = () => props.active?.() !== false && generation() !== undefined;
  const work = settingsWork(props.rootId, active);
  const rpc = settingsRpc(props.rootId, work.writeGeneration, work.writeGeneration);

  const loaded = signal<{ generation: number; snapshot: DecisionsSnapshot } | null>(null);
  const saved = () => {
    const current = loaded();
    return current && current.generation === generation() ? current.snapshot : null;
  };
  const needsEndpoint = () => saved()?.settings.url === '';
  const draft = signal<DecisionsSettings | null>(null);
  const key = work.secret('decisions_api');
  const timeout = signal('');
  const value = () => draft()!;
  const apply = (snapshot: DecisionsSnapshot) => {
    const connected = work.writeGeneration();
    if (connected === undefined || connected !== generation()) return;
    key.set('');
    const url = snapshot.settings.url;
    if (/#|^https?:\/\/[^/?]*@/i.test(url)) {
      loaded.set(null);
      throw new LocalizedSettingsError('Check the endpoint, model and timeout.');
    }
    if (url.includes('?') && !/^[^?]+\?api-version=\d{4}-\d{2}-\d{2}(-preview)?$/.test(url))
      snapshot = { ...snapshot, settings: { ...snapshot.settings, url: '' } };
    draft.set(snapshot.settings);
    timeout.set(String(snapshot.settings.timeoutMs));
    loaded.set({ generation: connected, snapshot });
  };
  const failure = () => tr('Could not read or update settings.');
  const reload = () =>
    void work.run(async () => {
      const snapshot = await rpc.query('workspaceDecisionsApi', 'snapshot', {});
      apply(snapshot);
    }, failure());
  let requested: number | undefined;
  effect(() => {
    const connected = generation();
    if (!active()) {
      loaded.set(null);
      requested = undefined;
      return;
    }
    if (work.busy() || requested === connected) return;
    requested = connected;
    untracked(reload);
  });
  const editingEndpoint = () => !!draft()?.enabled || needsEndpoint();
  const settingsDirty = () =>
    !!saved() &&
    (editingEndpoint()
      ? (value() !== saved()!.settings &&
          JSON.stringify(value()) !== JSON.stringify(saved()!.settings)) ||
        timeout().trim() !== String(saved()!.settings.timeoutMs)
      : saved()!.settings.enabled);
  const edit = (patch: Partial<DecisionsSettings>) => {
    key.set('');
    draft.set({ ...value(), ...patch });
  };
  const save = () =>
    void work.run(async () => {
      const current = saved();
      if (!current || !settingsDirty() || (editingEndpoint() && !value().url.trim())) return;
      const settings = !editingEndpoint()
        ? { ...current.settings, enabled: false }
        : {
            ...value(),
            url: value().url.trim(),
            model: value().model.trim(),
            timeoutMs: Number(timeout()),
          };
      const next = updatedDecision(
        await rpc.mutate('workspaceDecisionsApi', 'save', {
          revision: current.revision ?? null,
          settings,
        }),
      );
      apply(next);
    }, failure());
  const replace = () =>
    void work.run(async () => {
      const current = saved();
      if (!current?.settings.url || !value().enabled || settingsDirty() || !key().trim()) return;
      const confirmed = await confirmSettingAction(
        tr('Save API key'),
        tr('Save'),
        false,
        computerLabel() + '\n' + current.settings.url,
      );
      if (!work.canWrite()) return;
      if (!confirmed) {
        key.set('');
        return;
      }
      const secret = key().trim();
      if (!secret) return;
      const next = updatedDecision(
        await rpc.mutate(
          'workspaceDecisionsApi',
          'credential',
          {
            url: current.settings.url,
            revision: current.credentialRevision ?? null,
            target: { kind: 'api_key' },
            change: 'replace',
          },
          { secret },
        ),
      );
      apply(next);
    }, failure());
  const remove = () =>
    void work.run(async () => {
      const current = saved();
      if (!current?.settings.url || !current.apiKeyConfigured || settingsDirty() || key()) return;
      if (
        !(await confirmSettingAction(
          tr('Delete API key'),
          tr('Delete'),
          true,
          computerLabel() + '\n' + current.settings.url,
        )) ||
        !work.canWrite()
      )
        return;
      const next = updatedDecision(
        await rpc.mutate('workspaceDecisionsApi', 'credential', {
          url: current.settings.url,
          revision: current.credentialRevision ?? null,
          target: { kind: 'api_key' },
          change: 'remove',
        }),
      );
      apply(next);
    }, failure());
  return (
    <SettingsForm
      rootId={props.rootId}
      active={props.active}
      backLabel={props.backLabel}
      onBack={props.onBack}
      title={tr('Decision model')}
      computerInBody={fitsComputerSubtitle() ? undefined : computer()}
      work={work}
      ready={!!saved()}
      reload={reload}
      dirty={settingsDirty() || !!key()}
      save={save}
      saveDisabled={
        !settingsDirty() ||
        (editingEndpoint() &&
          (!/^\d+$/.test(timeout().trim()) ||
            !Number.isSafeInteger(Number(timeout())) ||
            Number(timeout()) <= 0 ||
            !value().model.trim() ||
            !value().url.trim()))
      }
    >
      <InsetGroup
        header={fitsComputerSubtitle() ? undefined : computerLabel()}
        footer={
          needsEndpoint()
            ? tr(
                'Enter a new endpoint URL, or manage the saved URL and its API key on your computer.',
              )
            : undefined
        }
      >
        <SettingSwitch
          title={tr('Enable decision model')}
          checked={value().enabled}
          disabled={work.busy()}
          change={(enabled) => edit({ enabled })}
        />
      </InsetGroup>
      <Presence
        when={editingEndpoint()}
        class="transition-opacity duration-200 ease-out motion-reduce:transition-none"
        startingClass="opacity-0"
        endingClass="opacity-0"
        style={{ pointerEvents: editingEndpoint() ? 'auto' : 'none' }}
      >
        <InsetGroup>
          <SettingChoice
            title={tr('Protocol')}
            multiline
            options={DECISION_PROTOCOL_PRESETS.map((p) => ({ id: p.protocol, label: p.label }))}
            value={value().protocol}
            disabled={work.busy()}
            change={(protocol) => {
              const next = selectProtocol(value(), protocol);
              edit(needsEndpoint() && !value().url.trim() ? { ...next, url: '' } : next);
            }}
            divider
          />
          <SettingField
            label={tr('Endpoint URL')}
            keyboard="url"
            value={value().url}
            disabled={work.busy()}
            edit={(url) => edit({ url })}
            divider
          />
          <SettingField
            label={tr('Model')}
            value={value().model}
            disabled={work.busy()}
            edit={(model) => edit({ model })}
            divider
          />
          <SettingField
            label={tr('Timeout (ms)')}
            keyboard="number-pad"
            value={timeout()}
            disabled={work.busy()}
            edit={(v) => {
              key.set('');
              timeout.set(v);
            }}
          />
        </InsetGroup>
      </Presence>
      <If when={!needsEndpoint() && (value().enabled || saved()?.apiKeyConfigured)}>
        <InsetGroup
          header={tr('API key')}
          footer={
            settingsDirty()
              ? tr('Save your provider settings before changing its API key.')
              : undefined
          }
        >
          <If when={value().enabled}>
            <SettingField
              label={saved()?.apiKeyConfigured ? tr('Replace API key') : tr('API key')}
              placeholder={saved()?.apiKeyConfigured ? tr('Stored API key') : undefined}
              secret
              value={key()}
              edit={key.set}
              disabled={work.busy() || settingsDirty()}
              divider
            />
            <GroupRow
              title={tr('Save API key')}
              tone="primary"
              disabled={work.busy() || settingsDirty() || !key().trim()}
              onPress={replace}
              divider={saved()?.apiKeyConfigured}
            />
          </If>
          <If when={saved()?.apiKeyConfigured}>
            <GroupRow
              title={tr('Delete API key')}
              subtitle={!value().enabled ? saved()?.settings.url : undefined}
              tone="destructive"
              disabled={settingsDirty() || !!key() || work.busy()}
              onPress={remove}
            />
          </If>
        </InsetGroup>
      </If>
    </SettingsForm>
  );
}
