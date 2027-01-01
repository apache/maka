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
import { presentInvite } from './SharingScreen';
import { tr } from '../../locale';
import { GroupRow, InsetGroup } from '../../ui';
import { activeHostInfo } from '../../state/hostPool';
import { settingsRpc, settingsWork, LocalizedSettingsError } from '../../state/settings/rpc';
import {
  grantInput,
  invite,
  type Scope,
  type Expiry,
  type Grant,
} from '../../state/settings/shares';
import { connectionCatalog, modelChoices } from '../../state/settings/models';
import {
  SettingsForm,
  SettingField,
  SettingChoice,
  confirmSettingAction,
  type SettingsPageProps,
} from './SettingsForm';

export function GrantEditor(props: SettingsPageProps & { shareId?: string }) {
  const work = settingsWork(props.rootId, props.active);
  const rpc = settingsRpc(props.rootId, work.writeGeneration, work.writeGeneration);
  const note = signal('');
  const preset = signal<'unlimited' | '100000' | '1000000' | 'custom'>('unlimited');
  const custom = signal('');
  const limit = () => (preset() === 'custom' ? custom() : preset() === 'unlimited' ? '' : preset());
  const expiry = signal<Expiry>(props.shareId ? 'keep' : '7');
  const scope = signal<Scope>({ models: { mode: 'none' }, externalAgents: { mode: 'none' } });
  const created = signal(false);
  const grant = signal<Grant | null>(null);
  const catalog = () =>
    Promise.all([
      connectionCatalog(rpc),
      modelChoices(rpc),
      activeHostInfo(props.rootId)?.endpoints.includes('agent')
        ? rpc.query('agent', 'externalAgents', {})
        : null,
    ]);
  const options = signal<Awaited<ReturnType<typeof catalog>> | null>(null);
  const failure = () => tr('Could not read or update settings.');
  const reload = () =>
    void work.run(async () => {
      const [rows, list] = await Promise.all([
        catalog(),
        props.shareId ? rpc.query('settings', 'listModelShares', {}) : null,
      ]);
      if (!work.canWrite()) return;
      if (list) {
        const item = list.shares.find((g) => g.shareId === props.shareId && g.status !== 'revoked');
        if (!item) throw new LocalizedSettingsError('Refresh and try again.');
        grant.set(item);
        scope.set(item.scope);
        note.set(item.note);
        const tokens = item.tokenLimit?.toString();
        if (tokens === '100000' || tokens === '1000000') preset.set(tokens);
        else if (tokens) {
          custom.set(tokens);
          preset.set('custom');
        }
      }
      options.set(rows);
    }, failure());
  effect(() => {
    if (props.active?.() !== false) untracked(reload);
  });
  const models = computed(() => {
    const m = scope().models;
    return m.mode === 'selected' ? m : null;
  });
  const agents = computed(() => {
    const a = scope().externalAgents;
    return a.mode === 'selected' ? a : null;
  });
  const choices = computed(
    () =>
      options()?.[1]
        .filter((m) => !m.selection.hostRootId)
        .map(({ selection: { modelId, connectionId }, label, connectionName }) => ({
          id: JSON.stringify([connectionId, modelId]),
          label: connectionName + ' · ' + label,
          modelId,
          connectionId,
        })) ?? [],
  );
  const modes = [
    { id: 'none', label: tr('None') },
    { id: 'selected', label: tr('Selected') },
    { id: 'all', label: tr('All') },
  ] as const;
  const input = () =>
    preset() === 'custom' && !custom().trim()
      ? null
      : grantInput(scope(), note(), limit(), expiry());
  const dirty = () =>
    !!options() &&
    (grant()
      ? scope() !== grant()!.scope ||
        expiry() !== 'keep' ||
        note() !== grant()!.note ||
        limit() !== (grant()!.tokenLimit?.toString() ?? '')
      : !!note() ||
        !!limit() ||
        expiry() !== '7' ||
        scope().models.mode !== 'none' ||
        scope().externalAgents.mode !== 'none');
  const save = () =>
    void work.run(async () => {
      const next = input();
      if (!next) return;
      const action = tr(props.shareId ? 'Save' : 'Create invite');
      if (
        !(await confirmSettingAction(
          action,
          action,
          false,
          tr('Anyone with access can use the selected resources on this computer.'),
        )) ||
        !work.canWrite()
      )
        return;
      if (props.shareId) {
        const current = (await rpc.query('settings', 'listModelShares', {})).shares.find(
          (g) => g.shareId === props.shareId,
        );
        if (
          !current ||
          current.updatedAtMs !== grant()!.updatedAtMs ||
          current.status !== grant()!.status
        )
          throw new LocalizedSettingsError(
            'These settings changed elsewhere. Reload before saving again.',
          );
        await rpc.mutate('settings', 'updateModelShare', { shareId: props.shareId, ...next });
      } else {
        const text = await invite(rpc, next);
        if (!work.canWrite()) return;
        created.set(true);
        await presentInvite(text, work.canWrite);
      }
      if (work.canWrite()) props.onBack();
    }, failure());
  return (
    <SettingsForm
      rootId={props.rootId}
      active={props.active}
      onBack={props.onBack}
      backLabel={tr('Model sharing')}
      title={tr(props.shareId ? 'Edit access' : 'Create invite')}
      work={work}
      ready={!!options()}
      reload={reload}
      save={save}
      dirty={!created() && dirty()}
      saveDisabled={created() || !input()}
    >
      <If when={!created()}>
        <InsetGroup>
          <SettingField
            label={tr('Note')}
            value={note()}
            edit={(v) => note.set(v)}
            disabled={work.busy()}
            divider
          />
          <SettingChoice
            title={tr('Token limit')}
            value={preset()}
            options={[
              { id: 'unlimited', label: tr('Unlimited') },
              { id: '100000', label: '100K' },
              { id: '1000000', label: '1M' },
              { id: 'custom', label: tr('Custom') },
            ]}
            disabled={work.busy()}
            change={(v) => preset.set(v)}
            divider
          />
          <If when={preset() === 'custom'}>
            <SettingField
              label={tr('Token limit')}
              keyboard="number-pad"
              value={limit()}
              edit={(v) => custom.set(v)}
              disabled={work.busy()}
              divider
            />
          </If>
          <SettingChoice
            title={tr('Access duration')}
            value={expiry()}
            options={[
              ...(props.shareId ? [{ id: 'keep' as const, label: tr('Unchanged') }] : []),
              { id: '1', label: tr('24 hours') },
              { id: '7', label: tr('7 days') },
              { id: '30', label: tr('30 days') },
              { id: 'never', label: tr('Unlimited') },
            ]}
            disabled={work.busy()}
            change={(v) => expiry.set(v)}
          />
        </InsetGroup>
        <InsetGroup>
          <SettingChoice
            title={tr('Models')}
            value={scope().models.mode}
            options={modes}
            disabled={work.busy()}
            change={(mode) =>
              scope.set({
                ...scope(),
                models:
                  mode === 'selected'
                    ? (models() ?? { mode, connectionIds: [], models: [] })
                    : { mode },
              })
            }
          />
          <If when={models()}>
            {(m) => (
              <>
                <SettingChoice
                  title={tr('Add connection')}
                  value=""
                  disabled={work.busy()}
                  options={options()![0]
                    .rows.filter((c) => !m().connectionIds.includes(c.basis.connectionId))
                    .map((c) => ({ id: c.basis.connectionId, label: c.name }))}
                  change={(id) =>
                    scope.set({
                      ...scope(),
                      models: { ...m(), connectionIds: [...m().connectionIds, id] },
                    })
                  }
                />
                <Each of={m().connectionIds} key={(id) => id}>
                  {(id) => (
                    <GroupRow
                      title={tr('Remove') + ' · ' + id()}
                      multiline
                      onPress={() =>
                        scope.set({
                          ...scope(),
                          models: {
                            ...m(),
                            connectionIds: m().connectionIds.filter((i) => i !== id()),
                          },
                        })
                      }
                      disabled={work.busy()}
                    />
                  )}
                </Each>
                <SettingChoice
                  title={tr('Add model')}
                  value=""
                  disabled={work.busy()}
                  options={choices().filter(
                    (c) =>
                      !m().models.some(
                        (x) => x.connectionId === c.connectionId && x.modelId === c.modelId,
                      ),
                  )}
                  change={(id) => {
                    const { connectionId, modelId } = choices().find((c) => c.id === id)!;
                    scope.set({
                      ...scope(),
                      models: { ...m(), models: [...m().models, { connectionId, modelId }] },
                    });
                  }}
                />
                <Each of={m().models} key={(v) => JSON.stringify(v)}>
                  {(v) => (
                    <GroupRow
                      title={tr('Remove') + ' · ' + v().connectionId + ' · ' + v().modelId}
                      multiline
                      onPress={() =>
                        scope.set({
                          ...scope(),
                          models: { ...m(), models: m().models.filter((i) => i !== v()) },
                        })
                      }
                      disabled={work.busy()}
                    />
                  )}
                </Each>
              </>
            )}
          </If>
        </InsetGroup>
        <InsetGroup>
          <SettingChoice
            title={tr('External Agents')}
            value={scope().externalAgents.mode}
            options={modes}
            disabled={work.busy()}
            change={(mode) =>
              scope.set({
                ...scope(),
                externalAgents:
                  mode === 'selected' ? (agents() ?? { mode, runtimes: [] }) : { mode },
              })
            }
          />
          <If when={agents()}>
            {(a) => (
              <>
                <SettingChoice
                  title={tr('Add external agent')}
                  value=""
                  disabled={work.busy()}
                  options={(options()![2]?.runtimes ?? [])
                    .filter((r) => !a().runtimes.includes(r.id))
                    .map((r) => ({ id: r.id, label: r.name }))}
                  change={(id) =>
                    scope.set({
                      ...scope(),
                      externalAgents: { mode: 'selected', runtimes: [...a().runtimes, id] },
                    })
                  }
                />
                <Each of={a().runtimes} key={(id) => id}>
                  {(id) => (
                    <GroupRow
                      title={tr('Remove') + ' · ' + id()}
                      multiline
                      disabled={work.busy()}
                      onPress={() =>
                        scope.set({
                          ...scope(),
                          externalAgents: {
                            mode: 'selected',
                            runtimes: a().runtimes.filter((i) => i !== id()),
                          },
                        })
                      }
                    />
                  )}
                </Each>
              </>
            )}
          </If>
        </InsetGroup>
      </If>
    </SettingsForm>
  );
}
