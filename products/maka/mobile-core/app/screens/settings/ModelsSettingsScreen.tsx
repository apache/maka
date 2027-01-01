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
import { AlertDialog } from 'nsh/base';
import { activeHostInfo } from '../../state/hostPool';
import type {
  Identity,
  SettingsConnectionSummary,
  SettingsPreferencesMutation,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import { formatCount, thinkingLevelLabel, tr } from '../../locale';
import { GroupRow, InsetGroup, SearchField, BannerNotice } from '../../ui';
import { connectionModelCountLabel } from '../../state/settings/modelDiscovery';
import {
  connectionCatalog,
  type ConnectionCatalog,
  modelChoices,
  modelConnectionLabels,
  modelLabel,
  providerCatalog,
  readConnection,
  setExternalRuntime,
  connectionBasis,
} from '../../state/settings/models';
import { DECISION_PROTOCOL_PRESETS } from '../../state/settings/decisions';
import { imageGenerationMenu } from '../../state/settings/imageGeneration';
import { LocalizedSettingsError, settingsRpc, settingsWork } from '../../state/settings/rpc';
import {
  SettingChoice,
  SettingSwitch,
  SettingStatus,
  SettingsForm,
  type SettingsPageProps,
} from './SettingsForm';

export function ModelsSettingsScreen(
  props: SettingsPageProps & {
    openSettings: (name: 'decisions' | 'sharing') => void;
    revision: number;
    onChanged: () => void;
    openConnection: (row: SettingsConnectionSummary) => void;
    openProviders: (catalog: () => ConnectionCatalog | null) => void;
  },
) {
  const work = settingsWork(props.rootId, props.active);
  const rpc = settingsRpc(props.rootId, work.writeGeneration);
  const readPreferences = async () => {
    const {
      revision,
      decisions,
      imageGeneration,
      imageGenerationChoices,
      imageGenerationResolved,
    } = await rpc.query('settings', 'assistantPreferences', {});
    return {
      revision,
      decisions,
      imageGeneration,
      imageGenerationChoices,
      imageGenerationResolved,
    };
  };
  const policies = [
    ['recommendTools', 'Recommend tools'],
    ['recommendSkills', 'Recommend skills'],
    ['computerRisk', 'Assess computer actions'],
    ['dynamicEffort', 'Dynamic reasoning effort'],
  ] as const;
  const hasDecision = computed(
    () => !!activeHostInfo(props.rootId)?.endpoints.includes('decisions_api'),
  );
  const generation = computed(() => activeHostInfo(props.rootId)?.generation);
  const readDecision = () => rpc.query('workspaceDecisionsApi', 'snapshot', {});
  const decision = signal<Awaited<ReturnType<typeof readDecision>> | null | undefined>(undefined);
  const showPolicies = () =>
    !!(decision()?.settings.enabled && decision()?.configured && data()?.preferences);
  const loadDecision = () =>
    readDecision().then(
      (value) => ({ value }),
      (error: unknown) => ({ value: null, error }),
    );
  const acceptDecision = (result: Awaited<ReturnType<typeof loadDecision>>) => {
    if (!work.canWrite() || !hasDecision()) return;
    decision.set(result.value);
    if ('error' in result)
      throw new LocalizedSettingsError('Could not read or update settings.', {
        cause: result.error,
      });
  };
  const shareSummary = signal('');
  effect(() => {
    if (props.active?.() === false || generation() === undefined) return;
    const current = work.fence();
    shareSummary.set(tr('Loading…'));
    void rpc.query('settings', 'listModelShares', {}).then(
      ({ shares, sources }) => {
        if (!current()) return;
        const outgoing = shares.filter((g) => g.status !== 'revoked').length;
        shareSummary.set(
          outgoing || sources.length
            ? tr('{count} shared · {sources} received', {
                count: formatCount(outgoing),
                sources: formatCount(sources.length),
              })
            : tr('Not configured'),
        );
      },
      () => {
        if (current()) shareSummary.set(tr('Unavailable'));
      },
    );
  });
  const decisionSummary = () => {
    const snapshot = decision();
    if (!snapshot) return tr(snapshot === undefined ? 'Loading…' : 'Unavailable');
    const { settings } = snapshot;
    const preset = DECISION_PROTOCOL_PRESETS.find((p) => p.protocol === settings.protocol);
    return [
      preset?.label ?? settings.protocol,
      settings.model,
      tr(!settings.enabled ? 'Off' : snapshot.configured ? 'Enabled' : 'Not configured'),
    ].join(' · ');
  };
  const loadPreferences = () =>
    readPreferences().then(
      (value) => ({ value }),
      (error: unknown) => ({ value: null, error }),
    );
  const data = signal<{
    // Undefined needs a fresh read after an interrupted save; null awaits manual retry.
    preferences: Awaited<ReturnType<typeof readPreferences>> | null | undefined;
    catalog: ConnectionCatalog;
    generation: number;
    revision: number;
    models: Awaited<ReturnType<typeof modelChoices>>;
    external: Awaited<ReturnType<typeof loadExternal>>;
  } | null>(null);
  const loadExternal = () =>
    activeHostInfo(props.rootId)?.endpoints.includes('agent')
      ? rpc.query('agent', 'externalAgents', {})
      : null;

  const load = async () => {
    const started = generation();
    const revision = props.revision;
    if (started === undefined) return;
    const [catalog, models, external, preferences, summary] = await Promise.all([
      connectionCatalog(rpc),
      modelChoices(rpc),
      loadExternal(),
      loadPreferences(),
      hasDecision() ? loadDecision() : null,
    ]);
    if (started === generation() && revision === props.revision) {
      data.set({
        catalog,
        models,
        external,
        preferences: preferences.value,
        generation: started,
        revision,
      });
      if (summary) acceptDecision(summary);
      if ('error' in preferences) throw preferences.error;
    }
  };
  const reload = () => void work.run(load);
  let requested: { generation: number; revision: number } | undefined;
  let refreshDecision = false;
  effect(() => {
    const connected = generation();
    const revision = props.revision;
    if (!hasDecision() || requested?.generation !== connected) decision.set(undefined);
    if (props.active?.() === false || !hasDecision()) refreshDecision = true;
    if (props.active?.() === false || work.busy() || connected === undefined) return;
    if (requested?.generation === connected && requested.revision === revision) {
      if (refreshDecision && hasDecision()) {
        refreshDecision = false;
        untracked(() => void work.run(async () => acceptDecision(await loadDecision())));
      }
      return;
    }
    refreshDecision = !hasDecision();
    requested = { generation: connected, revision };
    untracked(reload);
  });
  const ready = () => {
    const snapshot = data();
    return (
      !!snapshot && snapshot.generation === generation() && snapshot.revision === props.revision
    );
  };
  const currentCatalog = () => (!work.busy() && ready() ? data()!.catalog : null);
  const changeRuntime = async (id: string, enabled: boolean) => {
    const current = work.fence();
    if (enabled) {
      const { action } = await AlertDialog.show({
        title: tr('Confirm permissions and enable'),
        description: tr(
          'This agent runs in its native full-access mode. It can read and write files, run commands and access the network outside the Maka sandbox.',
        ),
        actions: [
          { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
          { id: 'enable', label: tr('Enable'), role: 'default' },
        ],
      });
      if (action !== 'enable') return;
    }
    if (!current()) return;
    await work.run(async () => {
      await setExternalRuntime(rpc, id, enabled);
      await load();
    });
  };
  const modelId = (connectionId: string, modelId: string) =>
    JSON.stringify([connectionId, modelId]);
  const selected = () => {
    const target = data()?.catalog.defaultTarget;
    return target ? modelId(target.connectionId, target.modelId) : '';
  };
  const currentModel = () =>
    data()?.models.find(
      (row) => modelId(row.selection.connectionId, row.selection.modelId) === selected(),
    );
  const modelOptions = () => {
    const snapshot = data();
    const labels = modelConnectionLabels(snapshot?.catalog);
    return [
      { id: '', label: tr('None') },
      ...(snapshot?.models ?? []).map((row) => ({
        id: modelId(row.selection.connectionId, row.selection.modelId),
        label: modelLabel(row.label, row.selection.connectionId, labels),
        source: {
          key: row.selection.connectionId,
          name: row.connectionName,
          label: row.label,
          modelId: row.selection.modelId,
        },
      })),
    ];
  };
  const imageMenu = computed(() => {
    const preferences = data()?.preferences;
    return (
      preferences &&
      imageGenerationMenu(preferences, {
        automatic: tr('Automatic'),
        off: tr('Off'),
        unavailable: tr('Unavailable'),
      })
    );
  });
  const refreshPreferences = async () => {
    const snapshot = data()!;
    const preferences = await loadPreferences();
    if (!work.canWrite() || !ready()) return;
    data.set({ ...snapshot, preferences: preferences.value });
    if ('error' in preferences) throw preferences.error;
  };
  effect(() => {
    if (work.busy() || !ready() || data()!.preferences !== undefined || props.active?.() === false)
      return;
    untracked(() => void work.run(refreshPreferences));
  });
  const changeImage = (id: string) => {
    const snapshot = data();
    const menu = imageMenu();
    if (!ready() || !snapshot?.preferences || !menu || id === menu.selected) return;
    const option = menu.options.find((item) => item.id === id);
    if (!option) return;
    changePolicy({ kind: 'image_generation', value: option.policy });
  };
  const changePolicy = (
    mutation: Extract<SettingsPreferencesMutation, { kind: 'decisions' | 'image_generation' }>,
  ) => {
    const snapshot = data();
    if (!ready() || !snapshot?.preferences) return;
    const expectedRevision = snapshot.preferences.revision;
    void work.run(async () => {
      try {
        const result = await rpc
          .mutate('settings', 'updateAssistantPreferences', {
            expectedRevision,
            mutation,
          })
          .catch((cause: unknown) => ({ kind: 'unknown' as const, cause }));
        if (!work.canWrite() || !ready()) return;
        if (result.kind === 'rejected')
          throw new Error(tr('Could not read or update settings.'), { cause: result.kind });
        // A lost reply does not tell us whether the Host committed the change.
        await refreshPreferences();
        if (result.kind === 'unknown') throw result.cause;
        if (result.kind === 'revision_conflict')
          throw new Error(tr('Refresh and try again.'), { cause: result.kind });
      } finally {
        if (!work.canWrite() && ready()) data.set({ ...snapshot, preferences: undefined });
      }
    });
  };
  const externalStatus = () => {
    switch (data()?.external?.state.kind) {
      case 'ready':
        return { label: tr('Ready'), tone: 'success' } as const;
      case 'enabled':
        return { label: tr('Enabled'), tone: 'success' } as const;
      case 'disabled':
        return { label: tr('Disabled'), tone: 'muted-foreground' } as const;
      case 'workspace_required':
        return { label: tr('Workspace required'), tone: 'warning' } as const;
      case 'unavailable':
        return { label: tr('Unavailable'), tone: 'destructive' } as const;
    }
  };
  return (
    <SettingsForm
      rootId={props.rootId}
      active={props.active}
      onBack={props.onBack}
      backLabel={props.backLabel}
      title={tr('Models & Connections')}
      work={work}
      ready={ready()}
      initialList={!data()}
      refreshable={ready()}
      reload={reload}
    >
      <If when={data()?.models.length || selected()}>
        <InsetGroup>
          <SettingChoice
            title={tr('Default model')}
            multiline
            divider={!!currentModel()?.thinkingLevels.length}
            value={selected()}
            options={modelOptions()}
            disabled={work.busy()}
            change={(id) =>
              void work.run(async () => {
                const target = data()!.models.find(
                  (row) => modelId(row.selection.connectionId, row.selection.modelId) === id,
                )?.selection;
                const result = await rpc.mutate('settings', 'setDefault', {
                  expectedCatalogRevision: data()!.catalog.revision,
                  target: target
                    ? { connectionId: target.connectionId, modelId: target.modelId }
                    : null,
                });
                if (result.kind !== 'committed')
                  throw new Error(tr('Could not read or update settings.'), { cause: result.kind });
                props.onChanged();
              })
            }
          />
          <If when={currentModel()?.thinkingLevels.length}>
            <SettingChoice
              title={tr('Default thinking level')}
              value={currentModel()?.defaultThinkingLevel ?? ''}
              options={currentModel()!.thinkingLevels.map((id) => ({
                id,
                label: thinkingLevelLabel(id),
              }))}
              disabled={work.busy()}
              change={(level) =>
                void work.run(async () => {
                  const target = currentModel()!.selection;
                  const detail = await readConnection(rpc, target.connectionId);
                  const modelOverrides = {
                    ...detail.editing.modelOverrides,
                    [target.modelId]: {
                      ...detail.editing.modelOverrides?.[target.modelId],
                      defaultThinkingLevel: level || undefined,
                    },
                  };
                  const result = await rpc.mutate('settings', 'update', {
                    expected: connectionBasis(detail.target),
                    changes: { modelOverrides },
                  });
                  if (result.kind !== 'committed')
                    throw new Error(tr('Could not read or update settings.'), {
                      cause: result.kind,
                    });
                  await load();
                })
              }
            />
          </If>
        </InsetGroup>
      </If>
      <InsetGroup>
        <If
          when={imageMenu()}
          else={
            <GroupRow
              title={tr('Image generation')}
              value={data()?.preferences === undefined ? tr('Loading…') : tr('Retry')}
              disabled={work.busy()}
              onPress={reload}
            />
          }
        >
          <SettingChoice
            title={tr('Image generation')}
            multiline
            value={imageMenu()!.selected}
            options={imageMenu()!.options}
            disabled={work.busy()}
            change={changeImage}
          />
        </If>
      </InsetGroup>
      <If when={hasDecision()}>
        <InsetGroup
          header={tr('Smart decisions')}
          footer={
            decision()?.settings.enabled && decision()?.configured
              ? tr(
                  'Risk checks send the action and control description, not screenshots, typed text or clipboard contents.',
                )
              : undefined
          }
        >
          <GroupRow
            title={tr('Decision model')}
            multiline
            subtitle={decisionSummary()}
            divider={showPolicies()}
            chevron
            disabled={work.busy()}
            onPress={() => props.openSettings('decisions')}
          />
          <If when={showPolicies()}>
            <Each of={policies} key={(p) => p[0]}>
              {(p, i) => (
                <SettingSwitch
                  title={tr(p()[1])}
                  checked={data()!.preferences!.decisions[p()[0]]}
                  disabled={work.busy()}
                  divider={i() < policies.length - 1}
                  change={(checked) =>
                    changePolicy({
                      kind: 'decisions',
                      value: { ...data()!.preferences!.decisions, [p()[0]]: checked },
                    })
                  }
                />
              )}
            </Each>
          </If>
        </InsetGroup>
      </If>
      <InsetGroup>
        <GroupRow
          title={tr('Model sharing')}
          multiline
          subtitle={shareSummary()}
          disabled={work.busy()}
          chevron
          onPress={() => {
            props.openSettings('sharing');
            data.update((v) => ({ ...v!, preferences: undefined }));
          }}
        />
      </InsetGroup>
      <InsetGroup header={tr('Connections')}>
        <Each of={data()?.catalog.rows ?? []} key={(row) => row.basis.connectionId}>
          {(row) => (
            <GroupRow
              title={row().name}
              subtitle={row().provider.name}
              value={connectionModelCountLabel(row(), formatCount)}
              disabled={work.busy() || !row().editable}
              chevron
              divider
              onPress={() => props.openConnection(row())}
            />
          )}
        </Each>
        <GroupRow
          title={tr('Add connection')}
          tone="primary"
          chevron
          disabled={!currentCatalog()}
          onPress={() => props.openProviders(currentCatalog)}
        />
      </InsetGroup>
      <If when={data()?.external}>
        <InsetGroup header={tr('External Agents')}>
          <Each of={data()?.external?.runtimes ?? []} key={(row) => row.id}>
            {(row) => (
              <SettingSwitch
                title={row().name}
                checked={row().enabled}
                divider
                disabled={
                  work.busy() || !activeHostInfo(props.rootId)?.endpoints.includes('management')
                }
                change={(enabled) => void changeRuntime(row().id, enabled)}
              />
            )}
          </Each>
          <If when={externalStatus()}>
            <GroupRow
              title={tr('Status')}
              trailing={
                <SettingStatus label={externalStatus()!.label} tone={externalStatus()!.tone} />
              }
            />
          </If>
        </InsetGroup>
      </If>
    </SettingsForm>
  );
}

export function ProviderPicker(
  props: SettingsPageProps & {
    catalog: () => ConnectionCatalog | null;
    onSelect: (provider: Identity, catalog: ConnectionCatalog) => void;
  },
) {
  const work = settingsWork(props.rootId, props.active);
  const rpc = settingsRpc(props.rootId, work.writeGeneration);
  const providers = signal<Awaited<ReturnType<typeof providerCatalog>> | null>(null);
  const search = signal('');
  const matches = computed(() =>
    (providers() ?? []).filter((row) =>
      row.label.toLowerCase().includes(search().trim().toLowerCase()),
    ),
  );
  const reload = () => void work.run(async () => providers.set(await providerCatalog(rpc)));
  reload();
  return (
    <SettingsForm
      rootId={props.rootId}
      active={props.active}
      onBack={props.onBack}
      backLabel={props.backLabel}
      title={tr('Provider')}
      work={work}
      ready={!!providers()}
      reload={reload}
    >
      <If
        when={props.catalog()}
        else={
          <BannerNotice
            title={tr('Refresh and try again.')}
            actionLabel={tr('Back')}
            onAction={props.onBack}
          />
        }
      >
        <SearchField placeholder={tr('Search providers')} value={search()} onChange={search.set} />
        <InsetGroup>
          <If when={!matches().length}>
            <GroupRow title={search().trim() ? tr('No matches') : tr('Unavailable')} />
            <GroupRow
              title={search().trim() ? tr('Clear search') : tr('Retry')}
              tone="primary"
              disabled={work.busy()}
              onPress={() => (search().trim() ? search.set('') : reload())}
            />
          </If>
          <Each of={matches()} key={(row) => JSON.stringify(row.identity)}>
            {(row, index) => (
              <GroupRow
                title={row().label}
                chevron
                divider={index() < matches().length - 1}
                disabled={work.busy()}
                onPress={() => {
                  const catalog = props.catalog();
                  if (catalog) props.onSelect(row().identity, catalog);
                }}
              />
            )}
          </Each>
        </InsetGroup>
      </If>
    </SettingsForm>
  );
}
