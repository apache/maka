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

import { cleanup, effect, signal, untracked } from 'nsh';
import { formatExpiryDate } from '../../../../workbench/app/memorySettingsCore';
import { tr } from '../../locale';
import { activeHostInfo } from '../../state/hostPool';
import {
  memoryChange,
  type MemoryFilter,
  type MemoryPage,
  type MemoryRecord,
} from '../../state/settings/memory';
import { LocalizedSettingsError, settingsRpc, settingsWork } from '../../state/settings/rpc';
import { GroupRow, InsetGroup, SearchField } from '../../ui';
import {
  confirmSettingAction,
  SettingChoice,
  SettingField,
  SettingsForm,
  SettingSwitch,
  type SettingsPageProps,
} from './SettingsForm';

export type MemoryTarget = { record: MemoryRecord } | { pinned: boolean };

const pageSize = 20;

function memoryAccess(rootId: string) {
  const info = activeHostInfo(rootId);
  return info?.endpoints.includes('settings') && info.endpoints.includes('agent')
    ? info.generation
    : undefined;
}

function memorySubtitle(record: MemoryRecord) {
  const parts = [record.source === 'user' ? tr('Added by you') : tr('Saved by Baka')];
  if (record.pinned) parts.push(tr('Pinned'));
  if (record.expiresAt != null) {
    const date = formatExpiryDate(record.expiresAt);
    parts.push(
      record.expiresAt <= Date.now()
        ? tr('Expired ({date})', { date })
        : tr('Expires {date}', { date }),
    );
  }
  return parts.join(' · ');
}

export function MemorySettingsScreen(
  props: SettingsPageProps & { open: (target: MemoryTarget) => void },
) {
  const work = settingsWork(props.rootId, props.active);
  const rpc = settingsRpc(props.rootId, work.writeGeneration);
  const search = signal('');
  const request = signal<{ query: string; filter: MemoryFilter; offset: number }>({
    query: '',
    filter: 'all',
    offset: 0,
  });
  const policy = signal<{ generation: number; revision: number; enabled: boolean } | null>(null);
  const page = signal<MemoryPage | null>(null);
  const generation = () => memoryAccess(props.rootId);
  const ready = () => !!policy() && policy()?.generation === generation();

  effect(() => {
    const query = search().trim();
    if (query === untracked(request).query) return;
    const timer = setTimeout(() => request.update((prev) => ({ ...prev, query, offset: 0 })), 250);
    cleanup(() => clearTimeout(timer));
  });

  const load = (refresh: boolean) => {
    const started = generation();
    if (started === undefined) {
      work.error.set(tr('Access denied.'));
      return;
    }
    const params = request();
    page.set(null);
    void work.run(async () => {
      const current = work.fence();
      if (refresh || !ready()) {
        const { revision, memory } = await rpc.query('settings', 'assistantPreferences', {});
        if (!current()) return;
        policy.set({
          generation: started,
          revision,
          enabled: memory.enabled && memory.agentReadEnabled,
        });
      }
      if (request() !== params) return;
      const result = await rpc.query('agent', 'memories', {
        ...params,
        includeExpired: true,
        limit: pageSize,
      });
      if (!current() || request() !== params) return;
      if (params.offset > 0 && params.offset >= result.total) {
        request.set({
          ...params,
          offset: Math.max(0, Math.ceil(result.total / pageSize) - 1) * pageSize,
        });
      } else page.set(result);
    });
  };
  let requested: ReturnType<typeof request> | undefined;
  let loadedGeneration: number | undefined;
  effect(() => {
    const connected = generation();
    if (props.active?.() === false || connected === undefined) {
      requested = undefined;
      return;
    }
    const params = request();
    const refresh = !requested || loadedGeneration !== connected;
    if (work.busy() || (!refresh && requested === params)) return;
    requested = params;
    loadedGeneration = connected;
    untracked(() => load(refresh));
  });

  const toggle = (enabled: boolean) => {
    const basis = policy();
    if (!basis || !ready()) return;
    void work.run(async () => {
      const result = await rpc.mutate('settings', 'updateAssistantPreferences', {
        expectedRevision: basis.revision,
        mutation: { kind: 'memory', value: { enabled, agentReadEnabled: enabled } },
      });
      if (!work.canWrite()) return;
      if (result.kind !== 'committed') throw new LocalizedSettingsError('Refresh and try again.');
      policy.set({ generation: basis.generation, revision: result.revision, enabled });
    });
  };

  const pinnedLabel = () => {
    const result = page();
    return result?.maxPinned && result.pinnedCount != null
      ? tr('Pinned ({count}/{max})', { count: result.pinnedCount, max: result.maxPinned })
      : tr('Pinned');
  };
  const move = (offset: number) => request.update((prev) => ({ ...prev, offset }));

  return (
    <SettingsForm
      rootId={props.rootId}
      active={props.active}
      onBack={props.onBack}
      backLabel={props.backLabel}
      title={tr('Memory')}
      work={work}
      ready={ready()}
      initialList
      reload={() => load(true)}
    >
      <InsetGroup
        footer={tr(
          'Baka keeps active personal memories at the start of conversations and maintains them directly.',
        )}
      >
        <SettingSwitch
          title={tr('Enable Baka memory')}
          checked={!!policy()?.enabled}
          disabled={work.busy()}
          change={toggle}
        />
      </InsetGroup>
      <SearchField placeholder={tr('Search memories')} value={search()} onChange={search.set} />
      <InsetGroup>
        <SettingChoice
          title={tr('Filter')}
          value={request().filter}
          options={[
            { id: 'all', label: tr('All') },
            { id: 'pinned', label: pinnedLabel() },
          ]}
          change={(filter: MemoryFilter) =>
            request.update((prev) => ({ ...prev, filter, offset: 0 }))
          }
          divider
        />
        <GroupRow
          title={tr('Add memory')}
          tone="primary"
          disabled={work.busy()}
          onPress={() => props.open({ pinned: request().filter === 'pinned' })}
        />
      </InsetGroup>
      <If when={page()}>
        <InsetGroup header={tr('Baka memories')}>
          <If when={!page()?.entries.length}>
            <GroupRow
              title={
                request().query || request().filter !== 'all'
                  ? tr('No matching memories found.')
                  : tr('No Baka memories yet.')
              }
            />
          </If>
          <Each of={page()?.entries ?? []} key={(record) => record.id}>
            {(record, index) => (
              <GroupRow
                title={record().content}
                subtitle={memorySubtitle(record())}
                chevron
                divider={index() + 1 < (page()?.entries.length ?? 0)}
                disabled={work.busy()}
                onPress={() => props.open({ record: record() })}
              />
            )}
          </Each>
        </InsetGroup>
        <If when={request().offset > 0 || page()?.nextOffset != null}>
          <InsetGroup
            header={tr('Page {page} of {total}', {
              page: Math.floor(request().offset / pageSize) + 1,
              total: Math.ceil((page()?.total ?? 0) / pageSize),
            })}
          >
            <If when={request().offset > 0}>
              <GroupRow
                title={tr('Previous page')}
                disabled={work.busy()}
                divider={page()?.nextOffset != null}
                onPress={() => move(Math.max(0, request().offset - pageSize))}
              />
            </If>
            <If when={page()?.nextOffset != null}>
              <GroupRow
                title={tr('Next page')}
                disabled={work.busy()}
                onPress={() => move(page()!.nextOffset!)}
              />
            </If>
          </InsetGroup>
        </If>
      </If>
    </SettingsForm>
  );
}

export function MemoryEditor(props: SettingsPageProps & { target: MemoryTarget }) {
  const work = settingsWork(props.rootId, props.active);
  const rpc = settingsRpc(props.rootId, work.writeGeneration);
  const target = props.target;
  const original = 'record' in target ? target.record : null;
  const initial = {
    content: original?.content ?? '',
    pinned: 'record' in target ? target.record.pinned : target.pinned,
    expiry: formatExpiryDate(original?.expiresAt),
  };
  const draft = signal(initial);
  const dirty = () =>
    draft().content.trim() !== initial.content.trim() ||
    draft().pinned !== initial.pinned ||
    draft().expiry.trim() !== initial.expiry;

  const verify = async () => {
    if (memoryAccess(props.rootId) === undefined)
      throw new LocalizedSettingsError('Access denied.');
    if (!original) return;
    const current = await rpc.query('agent', 'memory', { id: original.id });
    if (!current) throw new LocalizedSettingsError('This memory is no longer available.');
    if (current.updatedAt !== original.updatedAt)
      throw new LocalizedSettingsError(
        'This memory changed elsewhere. Review the latest version before saving.',
      );
  };
  const write = (change: ReturnType<typeof memoryChange>) =>
    void work.run(async () => {
      if (change === 'empty') throw new LocalizedSettingsError('Memory content cannot be empty.');
      if (change === 'invalidDate')
        throw new LocalizedSettingsError(
          'Use YYYY-MM-DD for the expiration date, or leave it blank.',
        );
      await verify();
      if (!work.canWrite()) return;
      const result = await rpc.mutate('agent', 'changeMemory', change);
      if (result.kind === 'not_found')
        throw new LocalizedSettingsError('This memory is no longer available.');
      if (work.canWrite()) props.onBack();
    });
  const remove = async () => {
    if (!original) return;
    const current = work.fence();
    if (
      (await confirmSettingAction(
        tr('Delete this memory?'),
        tr('Delete'),
        true,
        tr('This memory will be permanently deleted.'),
      )) &&
      current()
    )
      write({ kind: 'delete', id: original.id });
  };

  return (
    <SettingsForm
      rootId={props.rootId}
      active={props.active}
      onBack={props.onBack}
      backLabel={tr('Memory')}
      title={original ? tr('Edit memory') : tr('Add memory')}
      work={work}
      ready={memoryAccess(props.rootId) !== undefined}
      reload={() => void work.run(verify)}
      dirty={dirty()}
      save={() => write(memoryChange(original, draft()))}
    >
      <InsetGroup>
        <SettingField
          label={tr('What should Baka remember?')}
          prose
          value={draft().content}
          edit={(content) => draft.update((prev) => ({ ...prev, content }))}
          disabled={work.busy()}
          multiline
          divider
        />
        <SettingSwitch
          title={tr('Pin memory')}
          checked={draft().pinned}
          disabled={work.busy()}
          change={(pinned) => draft.update((prev) => ({ ...prev, pinned }))}
        />
      </InsetGroup>
      <InsetGroup footer={tr('Optional. Leave blank to keep this memory indefinitely.')}>
        <SettingField
          label={tr('Expiration date')}
          placeholder="YYYY-MM-DD"
          value={draft().expiry}
          disabled={work.busy()}
          edit={(expiry) => draft.update((prev) => ({ ...prev, expiry }))}
        />
      </InsetGroup>
      <If when={original}>
        <InsetGroup>
          <GroupRow
            title={tr('Delete memory')}
            tone="destructive"
            disabled={work.busy()}
            onPress={() => void remove()}
          />
        </InsetGroup>
      </If>
    </SettingsForm>
  );
}
