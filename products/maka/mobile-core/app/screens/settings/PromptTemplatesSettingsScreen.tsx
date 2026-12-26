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

import { computed, Scroll, type Signal, signal, token, View } from 'nsh';
import { Sheet } from 'nsh/base';
import {
  deletePromptTemplate,
  matchPromptTemplates,
  type PromptTemplate,
} from '../../../../workbench/app/promptTemplatesCore';
import { tr } from '../../locale';
import { activeHostInfo, hostById } from '../../state/hostPool';
import { type Preferences, templatePreview } from '../../state/promptTemplates';
import {
  savePromptTemplates,
  templateDirty,
  templateDraft,
  type TemplateDraft,
  upsertTemplate,
  validateTemplate,
} from '../../state/settings/promptTemplates';
import { settingsRpc, settingsWork } from '../../state/settings/rpc';
import { spacing } from '../../theme/tokens';
import {
  ActionButton,
  BannerNotice,
  GroupFooter,
  GroupRow,
  InsetGroup,
  SearchField,
} from '../../ui';
import { confirmDiscard, SheetHeader, sheetInsets } from '../../ui/SheetHeader';
import { confirmSettingAction, SettingChoice, SettingField } from './SettingsForm';

export function PromptTemplatesSettingsScreen(props: {
  rootId: string;
  active?: () => boolean;
  generation: number;
  preferences: Preferences;
  draft: Signal<TemplateDraft | null>;
  onUpdate: (preferences: Preferences, generation: number) => void;
  onClose: () => void;
}) {
  const layout = sheetInsets();
  const work = settingsWork(props.rootId, props.active);
  const rpc = settingsRpc(props.rootId, work.writeGeneration);
  const query = signal('');
  const draft = props.draft;
  const items = () => props.preferences.promptTemplates;
  const matches = computed(() => matchPromptTemplates(items(), query()));
  const validation = computed(() => {
    const edit = draft();
    return edit && validateTemplate(edit, items());
  });
  const issue = () => {
    const result = validation();
    if (!result || !draft()?.name.trim()) return;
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
  const conflict = signal(false);
  const stale = () => conflict() || props.generation !== activeHostInfo(props.rootId)?.generation;
  const dirty = () => templateDirty(draft());
  const canDismiss = () => !work.busy() && !dirty();
  const back = async () => {
    if (work.busy()) return;
    const current = work.fence();
    if (dirty() && !(await confirmDiscard())) return;
    if (!current()) return;
    work.error.set('');
    if (draft()) draft.set(null);
    else props.onClose();
  };
  const refresh = async () => {
    if (work.busy()) return;
    const current = work.fence();
    if (dirty() && !(await confirmDiscard())) return;
    if (!current()) return;
    await work.run(async () => {
      const generation = work.writeGeneration();
      if (generation === undefined) return;
      const next = await rpc.query('settings', 'assistantPreferences', {});
      if (!work.canWrite()) return;
      props.onUpdate(next, generation);
      conflict.set(false);
      draft.set(null);
    });
  };
  const commit = (templates: PromptTemplate[]) => {
    if (work.busy() || stale()) return;
    const basis = props.preferences;
    void work.run(async () => {
      if (!work.canWrite()) return;
      const result = await savePromptTemplates(
        rpc,
        props.rootId,
        props.generation,
        basis.revision,
        templates,
      );
      if (!work.canWrite()) return;
      if (result.kind === 'revision_conflict') {
        conflict.set(true);
        return;
      }
      if (result.kind === 'rejected')
        throw new Error(tr('Could not load or save prompt templates.'));
      props.onUpdate(
        { ...basis, revision: result.revision, promptTemplates: templates },
        props.generation,
      );
      draft.set(null);
      query.set('');
    });
  };
  const remove = async (original: PromptTemplate) => {
    const current = work.fence();
    const confirmed = await confirmSettingAction(
      tr('Delete /{name}? This cannot be undone.', { name: original.name }),
      tr('Delete'),
    );
    if (confirmed && current() && draft()?.original === original)
      commit(deletePromptTemplate(items(), original.id));
  };
  const update = (patch: Partial<Omit<TemplateDraft, 'original'>>) =>
    draft.update((value) => value && { ...value, ...patch });
  const canSave = () => dirty() && validation()?.valid && !stale() && !work.busy();
  const computer = () => hostById(props.rootId)?.hostName;
  return (
    <Sheet
      open
      detents={['large']}
      accessibilityLabel={tr('Prompt templates')}
      closeOnSwipe={canDismiss()}
      closeOnEscape={canDismiss()}
      closeOnBackdropPress={canDismiss()}
      onOpenChange={({ open }) => {
        if (!open && canDismiss()) {
          draft.set(null);
          props.onClose();
        }
      }}
      backdropStyle={{ backgroundColor: token('scrim') }}
      popupStyle={{
        backgroundColor: token('grouped-bg'),
        ...layout.extraGutters(),
        ...layout.keyboardBounds(),
      }}
    >
      <SheetHeader
        title={
          draft()
            ? draft()?.original
              ? tr('Edit template')
              : tr('New template')
            : tr('Prompt templates')
        }
        action={draft() ? tr('Back') : tr('Done')}
        disabled={work.busy()}
        onPress={() => void back()}
      />
      <If when={stale() || work.error()}>
        <BannerNotice
          tone="warning"
          source={computer()}
          title={
            work.error() || tr('These settings changed elsewhere. Reload before saving again.')
          }
          actionLabel={stale() && !work.busy() ? tr('Refresh') : undefined}
          onAction={() => void refresh()}
        />
      </If>
      <If when={!draft()}>
        <SearchField
          value={query()}
          placeholder={tr('Search prompt templates…')}
          onChange={query.set}
        />
        <Scroll
          style={{ flex: 1 }}
          refreshing={work.busy()}
          onRefresh={() => void refresh()}
          keyboardDismissMode="interactive"
          keyboardShouldPersistTaps="handled"
          contentStyle={{ paddingBottom: layout.bottomPadding() }}
        >
          <InsetGroup elevated header={computer()}>
            <GroupRow
              tone="primary"
              title={tr('New template')}
              disabled={work.busy() || stale()}
              onPress={() => draft.set(templateDraft())}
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
                  onPress={() => draft.set(templateDraft(item()))}
                />
              )}
            </Each>
          </InsetGroup>
          <If when={!matches().length}>
            <GroupFooter
              text={
                items().length
                  ? tr('No matching prompt templates.')
                  : tr('No prompt templates yet.')
              }
            />
          </If>
        </Scroll>
      </If>
      <If when={draft()}>
        {(edit) => (
          <>
            <Scroll
              style={{ flex: 1 }}
              keyboardDismissMode="interactive"
              keyboardShouldPersistTaps="handled"
            >
              <InsetGroup elevated header={computer()} footer={issue()}>
                <SettingField
                  label={tr('Shortcut')}
                  value={edit().name}
                  placeholder="/review"
                  disabled={work.busy()}
                  edit={(name) => update({ name })}
                  divider
                />
                <SettingField
                  label={tr('Title (optional)')}
                  value={edit().title}
                  disabled={work.busy()}
                  edit={(title) => update({ title })}
                />
              </InsetGroup>
              <InsetGroup elevated>
                <SettingField
                  label={tr('Prompt')}
                  value={edit().content}
                  multiline
                  disabled={work.busy()}
                  edit={(content) => update({ content })}
                />
              </InsetGroup>
              <InsetGroup elevated>
                <SettingChoice
                  title={tr('Pin to Baka bar')}
                  value={edit().pinAction ?? 'off'}
                  options={[
                    { id: 'off', label: tr('Off') },
                    { id: 'insert', label: tr('Insert') },
                    { id: 'send', label: tr('Send') },
                  ]}
                  disabled={work.busy()}
                  change={(action) => update({ pinAction: action === 'off' ? null : action })}
                />
              </InsetGroup>
              <If when={edit().original}>
                {(original) => (
                  <InsetGroup elevated>
                    <GroupRow
                      title={tr('Delete')}
                      tone="destructive"
                      disabled={work.busy() || stale()}
                      onPress={() => void remove(original())}
                    />
                  </InsetGroup>
                )}
              </If>
            </Scroll>
            <View
              style={{
                paddingHorizontal: spacing.pageX,
                paddingTop: 8,
                paddingBottom: layout.bottomPadding(),
              }}
            >
              <ActionButton
                title={work.busy() ? tr('Working…') : tr('Save')}
                disabled={!canSave()}
                onPress={() => {
                  if (canSave()) commit(upsertTemplate(edit(), items()));
                }}
              />
            </View>
          </>
        )}
      </If>
    </Sheet>
  );
}
