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

import { computed, type Signal, signal } from 'nsh';
import {
  deletePromptTemplate,
  matchPromptTemplates,
  type PromptTemplate,
} from '../../../../workbench/app/promptTemplatesCore';
import { tr } from '../../locale';
import { activeHostInfo } from '../../state/hostPool';
import { type Preferences, templatePreview } from '../../state/promptTemplates';
import type { PreferencesUpdate } from '../../state/settings/general';
import {
  publishPromptTemplates,
  savePromptTemplates,
  templateDirty,
  templateDraft,
  type TemplateDraft,
  upsertTemplate,
  validateTemplate,
} from '../../state/settings/promptTemplates';
import { settingsRpc, settingsWork } from '../../state/settings/rpc';
import { BannerNotice, GroupFooter, GroupRow, InsetGroup, SearchField } from '../../ui';
import { confirmDiscard } from '../../ui/SheetHeader';
import {
  confirmSettingAction,
  SettingChoice,
  SettingField,
  SettingsForm,
  type SettingsPageProps,
} from './SettingsForm';

export interface PromptTemplatesTarget {
  snapshot: () => { preferences: Preferences; generation: number };
  update: (next: PreferencesUpdate) => void;
}

export interface PromptTemplateTarget extends PromptTemplatesTarget {
  original?: PromptTemplate;
  conflict: Signal<boolean>;
}

function templatePage(
  props: SettingsPageProps & { target: PromptTemplatesTarget },
  conflict: Signal<boolean>,
) {
  const work = settingsWork(props.rootId, props.active);
  const rpc = settingsRpc(props.rootId, work.writeGeneration);
  const stale = () =>
    conflict() || props.target.snapshot().generation !== activeHostInfo(props.rootId)?.generation;
  const refresh = (done?: () => void) =>
    void work.run(async () => {
      const generation = work.writeGeneration();
      if (generation === undefined) return;
      const next = await rpc.query('settings', 'assistantPreferences', {});
      if (!work.canWrite()) return;
      props.target.update({ preferences: next, generation });
      publishPromptTemplates(props.rootId, generation, next.promptTemplates);
      conflict.set(false);
      done?.();
    });
  return { work, rpc, stale, refresh };
}

function RefreshNotice(props: { busy: boolean; refresh: () => void }) {
  return (
    <BannerNotice
      tone="warning"
      title={tr('These settings changed elsewhere. Reload before saving again.')}
      actionLabel={props.busy ? undefined : tr('Refresh')}
      onAction={props.refresh}
    />
  );
}

export function PromptTemplatesSettingsScreen(
  props: SettingsPageProps & {
    target: PromptTemplatesTarget;
    open: (target: PromptTemplateTarget) => void;
  },
) {
  const conflict = signal(false);
  const { work, stale, refresh } = templatePage(props, conflict);
  const query = signal('');
  const items = () => props.target.snapshot().preferences.promptTemplates;
  const matches = computed(() => matchPromptTemplates(items(), query()));
  const open = (original?: PromptTemplate) => {
    const basis = props.target.snapshot();
    props.open({
      original,
      conflict,
      snapshot: () => basis,
      update: (next) => {
        props.target.update(next);
        query.set('');
      },
    });
  };
  return (
    <SettingsForm
      rootId={props.rootId}
      active={props.active}
      onBack={props.onBack}
      backLabel={tr('General')}
      title={tr('Prompt templates')}
      work={work}
      ready
      refreshable
      reload={() => refresh()}
    >
      <If when={stale()}>
        <RefreshNotice busy={work.busy()} refresh={() => refresh()} />
      </If>
      <SearchField
        value={query()}
        placeholder={tr('Search prompt templates…')}
        onChange={query.set}
      />
      <InsetGroup>
        <GroupRow
          tone="primary"
          title={tr('New template')}
          disabled={work.busy() || stale()}
          onPress={() => open()}
          divider={matches().length > 0}
        />
        <Each of={matches()} key={(item) => item.id}>
          {(item, index) => (
            <GroupRow
              title={'/' + item().name}
              subtitle={item().title || templatePreview(item().content)}
              value={
                item().pinAction === 'send'
                  ? tr('Pinned · Send')
                  : item().pinAction === 'insert'
                    ? tr('Pinned · Insert')
                    : undefined
              }
              disabled={work.busy() || stale()}
              chevron
              divider={index() + 1 < matches().length}
              onPress={() => open(item())}
            />
          )}
        </Each>
      </InsetGroup>
      <If when={!matches().length}>
        <GroupFooter
          text={
            items().length ? tr('No matching prompt templates.') : tr('No prompt templates yet.')
          }
        />
      </If>
    </SettingsForm>
  );
}

export function PromptTemplateEditor(props: SettingsPageProps & { target: PromptTemplateTarget }) {
  const { work, rpc, stale, refresh } = templatePage(props, props.target.conflict);
  const { preferences, generation } = props.target.snapshot();
  const items = preferences.promptTemplates;
  const draft = signal(templateDraft(props.target.original));
  const dirty = () => templateDirty(draft());
  const validation = computed(() => validateTemplate(draft(), items));
  const issue = () => {
    const result = validation();
    if (!draft().name.trim()) return;
    switch (result.nameIssue) {
      case 'empty':
      case 'invalid':
        return tr(
          'Use lowercase letters, numbers, dots, underscores, or hyphens, starting with a letter or number.',
        );
      case 'duplicate':
        return tr('A template named /{name} already exists.', { name: result.name });
      case 'reserved':
        return tr('/{name} is reserved by a built-in command.', { name: result.name });
    }
  };
  const reload = async () => {
    if (work.busy()) return;
    const current = work.fence();
    if (dirty() && !(await confirmDiscard())) return;
    if (current()) refresh(props.onBack);
  };
  const commit = (templates: PromptTemplate[]) => {
    if (work.busy() || stale()) return;
    void work.run(async () => {
      if (!work.canWrite()) return;
      const result = await savePromptTemplates(
        rpc,
        props.rootId,
        generation,
        preferences.revision,
        templates,
      );
      if (!work.canWrite()) return;
      if (result.kind === 'revision_conflict') {
        props.target.conflict.set(true);
        return;
      }
      if (result.kind === 'rejected')
        throw new Error(tr('Could not load or save prompt templates.'));
      props.target.update({
        preferences: { ...preferences, revision: result.revision, promptTemplates: templates },
        generation,
        committedFrom: preferences.revision,
      });
      props.onBack();
    });
  };
  const remove = async (original: PromptTemplate) => {
    const current = work.fence();
    const confirmed = await confirmSettingAction(
      tr('Delete /{name}? This cannot be undone.', { name: original.name }),
      tr('Delete'),
    );
    if (confirmed && current()) commit(deletePromptTemplate(items, original.id));
  };
  const update = (patch: Partial<Omit<TemplateDraft, 'original'>>) =>
    draft.update((value) => ({ ...value, ...patch }));
  return (
    <SettingsForm
      rootId={props.rootId}
      active={props.active}
      onBack={props.onBack}
      backLabel={tr('Prompt templates')}
      title={props.target.original ? tr('Edit template') : tr('New template')}
      work={work}
      ready
      reload={() => void reload()}
      dirty={dirty()}
      saveDisabled={!validation().valid || stale()}
      save={() => commit(upsertTemplate(draft(), items))}
    >
      <If when={stale()}>
        <RefreshNotice busy={work.busy()} refresh={() => void reload()} />
      </If>
      <InsetGroup footer={issue()}>
        <SettingField
          label={tr('Shortcut')}
          value={draft().name}
          placeholder="/review"
          disabled={work.busy()}
          edit={(name) => update({ name })}
          divider
        />
        <SettingField
          label={tr('Title (optional)')}
          prose
          value={draft().title}
          disabled={work.busy()}
          edit={(title) => update({ title })}
        />
      </InsetGroup>
      <InsetGroup>
        <SettingField
          label={tr('Prompt')}
          prose
          value={draft().content}
          multiline
          disabled={work.busy()}
          edit={(content) => update({ content })}
        />
      </InsetGroup>
      <InsetGroup>
        <SettingChoice
          title={tr('Pin to Baka bar')}
          value={draft().pinAction ?? 'off'}
          options={[
            { id: 'off', label: tr('Off') },
            { id: 'insert', label: tr('Insert') },
            { id: 'send', label: tr('Send') },
          ]}
          disabled={work.busy()}
          change={(action) => update({ pinAction: action === 'off' ? null : action })}
        />
      </InsetGroup>
      <If when={draft().original}>
        {(original) => (
          <InsetGroup>
            <GroupRow
              title={tr('Delete')}
              tone="destructive"
              disabled={work.busy() || stale()}
              onPress={() => void remove(original())}
            />
          </InsetGroup>
        )}
      </If>
    </SettingsForm>
  );
}
