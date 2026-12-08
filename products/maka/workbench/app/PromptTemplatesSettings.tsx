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

import { effect, platform, signal, Text, untracked, View } from 'nsh';
import { tr } from './locale';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { initializePromptTemplates, promptTemplates } from './promptTemplates';
import {
  conflictsWithBuiltinSlashCommand,
  matchPromptTemplates,
  promptTemplateDetail,
  validatePromptTemplateDraft,
  type PromptTemplate,
} from './promptTemplatesCore';
import { SettingsAnchor } from './SettingsAnchor';
import { SettingsEditor, SettingsField } from './SettingsField';
import {
  RowLine,
  SettingsBody,
  SettingsButton,
  SettingsConfirm,
  SettingsDiscard,
  SettingsProblem,
  SettingsRow,
  SettingsSearch,
  SettingsSection,
  settingsInset,
} from './SettingsPage';
import { errorText, renderText } from './text';
import { C, fontSizes, fontWeights, menuDetailTextStyle } from './ui';

type TemplateDraft = {
  id: string | null;
  name: string;
  title: string;
  content: string;
  original: { name: string; title: string; content: string } | null;
};

export function PromptTemplatesSettings(props: { createTrigger?: () => number } = {}) {
  void initializePromptTemplates();
  const query = signal('');
  const editor = signal<TemplateDraft | null>(null);
  const deleting = signal<PromptTemplate | null>(null);
  const discarding = signal(false);
  const saveError = signal<string | null>(null);
  const deleteError = signal<string | null>(null);
  const composingName = signal(false);
  const composingTitle = signal(false);
  const composingContent = signal(false);

  const anyComposing = () => composingName() || composingTitle() || composingContent();
  const resetComposing = () => {
    composingName.set(false);
    composingTitle.set(false);
    composingContent.set(false);
  };

  const openCreate = () => {
    if (promptTemplates.status() === 'failed') return;
    resetComposing();
    saveError.set(null);
    discarding.set(false);
    editor.set({
      id: null,
      name: '',
      title: '',
      content: '',
      original: null,
    });
  };

  const openEdit = (template: PromptTemplate) => {
    resetComposing();
    saveError.set(null);
    discarding.set(false);
    editor.set({
      id: template.id,
      name: template.name,
      title: template.title,
      content: template.content,
      original: {
        name: template.name,
        title: template.title,
        content: template.content,
      },
    });
  };

  let lastTrigger = untracked(() => props.createTrigger?.() ?? 0);
  effect(() => {
    const next = props.createTrigger?.() ?? 0;
    if (next !== lastTrigger) {
      lastTrigger = next;
      if (next > 0) untracked(openCreate);
    }
  });

  const all = () => promptTemplates.templates();
  const filtered = () => matchPromptTemplates(all(), query());
  const loadFailure = () => {
    const current = promptTemplates.failure();
    return current?.operation === 'load' ? current : null;
  };
  const saving = () => promptTemplates.saving();

  const validation = () => {
    const draft = editor();
    if (!draft) return null;
    return validatePromptTemplateDraft(draft, all(), draft.id);
  };

  const dirty = () => {
    const draft = editor();
    if (!draft) return false;
    if (!draft.original) {
      return (
        draft.name.trim().length > 0 ||
        draft.title.trim().length > 0 ||
        draft.content.trim().length > 0
      );
    }
    const current = validation();
    return (
      (current?.name ?? draft.name.trim()) !== draft.original.name ||
      draft.title.trim() !== draft.original.title ||
      draft.content !== draft.original.content
    );
  };

  const nameError = () => {
    const draft = editor();
    const result = validation();
    if (!draft || !result || !draft.name.trim()) return undefined;
    if (result.nameIssue === 'empty' || result.nameIssue === 'invalid') {
      return tr(
        'Use lowercase letters, numbers, dots, underscores, or hyphens, starting with a letter or number (up to 48 characters).',
      );
    }
    if (result.nameIssue === 'duplicate') {
      return tr('A template named /{name} already exists.', { name: result.name });
    }
    return undefined;
  };

  const closeEditorImmediately = () => {
    resetComposing();
    saveError.set(null);
    discarding.set(false);
    editor.set(null);
  };

  const requestCloseEditor = () => {
    if (saving()) return;
    if (dirty()) {
      discarding.set(true);
      return;
    }
    closeEditorImmediately();
  };

  const handleEditorEscape = () => {
    if (anyComposing() || saving() || deleting() !== null || discarding()) return;
    requestCloseEditor();
  };

  const saveEditor = async () => {
    const draft = editor();
    const result = validation();
    if (!draft || !result || !result.valid || !dirty() || saving()) return;
    saveError.set(null);
    const outcome = await promptTemplates.save(
      {
        name: draft.name,
        title: draft.title,
        content: draft.content,
      },
      draft.id,
    );
    if (!outcome.ok) {
      saveError.set(
        renderText(errorText(outcome.reason, 'Could not load or save prompt templates.')),
      );
      return;
    }
    if (editor() === draft) closeEditorImmediately();
  };

  const updateDraft = (patch: Partial<Pick<TemplateDraft, 'name' | 'title' | 'content'>>) => {
    const draft = editor();
    if (!draft) return;
    saveError.set(null);
    editor.set({ ...draft, ...patch });
  };

  const requestDelete = (target: PromptTemplate) => {
    deleteError.set(null);
    deleting.set(target);
  };

  const requestDeleteFromEditor = () => {
    const draft = editor();
    if (!draft?.id || saving()) return;
    const target = all().find((item) => item.id === draft.id);
    if (!target) return;
    requestDelete(target);
  };

  const confirmDelete = async () => {
    const target = deleting();
    if (!target || saving()) return;
    deleteError.set(null);
    const outcome = await promptTemplates.remove(target.id);
    if (!outcome.ok) {
      deleteError.set(
        renderText(errorText(outcome.reason, 'Could not load or save prompt templates.')),
      );
      return;
    }
    if (deleting()?.id === target.id) deleting.set(null);
    if (editor()?.id === target.id) closeEditorImmediately();
  };

  const discardName = () => {
    const draft = editor();
    if (!draft) return undefined;
    if (draft.original) return `/${draft.original.name}`;
    const normalized = validation()?.name;
    return normalized ? `/${normalized}` : tr('New template');
  };

  return (
    <>
      <SettingsBody>
        <If when={loadFailure() !== null}>
          <SettingsProblem
            message={renderText(
              errorText(loadFailure()?.reason, 'Could not load or save prompt templates.'),
            )}
            retry={() => void promptTemplates.initialize()}
          />
        </If>
        <If when={all().length > 0}>
          <SettingsSearch label={tr('Search templates')} value={query()} change={query.set} />
        </If>
        <SettingsAnchor id="prompt-templates">
          <SettingsSection title={tr('Prompt templates')}>
            <Each of={filtered()} key={(item) => item.id}>
              {(item) => (
                <SettingsAnchor id={`prompt-template:${item().id}`}>
                  <View style={{ flexDirection: 'row', alignItems: 'center' }}>
                    <RowLine />
                    <View style={{ flex: 1, minWidth: 0 }}>
                      <SettingsRow
                        label={`/${item().name}`}
                        description={promptTemplateDetail(item())}
                        status={
                          conflictsWithBuiltinSlashCommand(item().name)
                            ? tr('Conflicts with built-in command')
                            : undefined
                        }
                        accessibilityLabel={tr('Edit /{name}', { name: item().name })}
                        opens
                        line={false}
                        onPress={() => openEdit(item())}
                      />
                    </View>
                    <View
                      style={{
                        paddingHorizontal: settingsInset,
                        alignSelf: 'stretch',
                        alignItems: 'center',
                        justifyContent: 'center',
                      }}
                    >
                      <SettingsButton
                        label={tr('Delete')}
                        tone="quiet"
                        accessibilityLabel={tr('Delete /{name}', { name: item().name })}
                        onPress={() => requestDelete(item())}
                      />
                    </View>
                  </View>
                </SettingsAnchor>
              )}
            </Each>
            <If when={promptTemplates.status() === 'ready' && all().length === 0}>
              <SettingsRow
                label={tr('No prompt templates yet.')}
                tone="muted"
                trailing={
                  <SettingsButton label={tr('New template')} tone="primary" onPress={openCreate} />
                }
              />
            </If>
            <If when={all().length > 0 && filtered().length === 0}>
              <SettingsRow label={tr('No matching prompt templates.')} tone="muted" />
            </If>
          </SettingsSection>
        </SettingsAnchor>
      </SettingsBody>

      <If when={editor() !== null}>
        <ModalDialog
          size="editor"
          height={640}
          accessibilityLabel={editor()?.id ? tr('Edit template') : tr('New template')}
          onCancel={handleEditorEscape}
        >
          <DialogHeader title={editor()?.id ? tr('Edit template') : tr('New template')} />
          <View style={{ gap: 12 }}>
            <SettingsField
              label={tr('Shortcut')}
              placeholder="review"
              value={editor()?.name ?? ''}
              change={(value) => updateDraft({ name: value })}
              composing={composingName.set}
              disabled={saving()}
              autoFocus={platform.idiom !== 'phone' && platform.idiom !== 'pad'}
              error={nameError()}
              hint={
                !nameError() && !validation()?.conflictsWithCommand && validation()?.name
                  ? tr('Type /{name} in the composer to insert.', { name: validation()!.name })
                  : undefined
              }
            />
            <If when={validation()?.conflictsWithCommand}>
              <Text style={{ color: C.warning, ...menuDetailTextStyle }}>
                {tr(
                  'Conflicts with the built-in /{name} command. Built-in commands take priority at the start of a message.',
                  { name: validation()?.name ?? '' },
                )}
              </Text>
            </If>
            <SettingsField
              label={tr('Title (optional)')}
              placeholder={tr('Code review')}
              value={editor()?.title ?? ''}
              change={(value) => updateDraft({ title: value })}
              composing={composingTitle.set}
              disabled={saving()}
            />
          </View>
          <View style={{ flex: 1, minHeight: 160, gap: 8 }}>
            <Text
              style={{
                color: C.secondary,
                fontSize: fontSizes.secondary,
                fontWeight: fontWeights.medium,
              }}
            >
              {tr('Prompt')}
            </Text>
            <SettingsEditor
              label={tr('Prompt')}
              placeholder={tr('Enter the prompt text to insert…')}
              value={editor()?.content ?? ''}
              change={(value) => updateDraft({ content: value })}
              composing={composingContent.set}
              disabled={saving()}
            />
          </View>
          <If when={saveError() !== null}>
            <SettingsProblem message={saveError() ?? undefined} />
          </If>
          <DialogFooter>
            <If when={Boolean(editor()?.id)}>
              <SettingsButton
                label={tr('Delete')}
                tone="danger"
                disabled={saving()}
                onPress={requestDeleteFromEditor}
              />
            </If>
            <View style={{ flex: 1 }} />
            <SettingsButton
              label={tr('Cancel')}
              tone="quiet"
              disabled={saving()}
              onPress={requestCloseEditor}
            />
            <SettingsButton
              label={tr('Save')}
              tone="primary"
              disabled={!validation()?.valid || !dirty() || saving()}
              onPress={() => void saveEditor()}
            />
          </DialogFooter>
        </ModalDialog>
      </If>

      <If when={discarding()}>
        <SettingsDiscard
          name={discardName()}
          onDiscard={closeEditorImmediately}
          onKeep={() => discarding.set(false)}
        />
      </If>

      <If when={deleting() !== null}>
        <SettingsConfirm
          title={tr('Delete template')}
          body={tr('Delete /{name}? This cannot be undone.', { name: deleting()?.name ?? '' })}
          error={deleteError() ?? undefined}
          confirm={tr('Delete')}
          destructive
          disabled={saving()}
          onConfirm={() => void confirmDelete()}
          onCancel={() => {
            deleteError.set(null);
            deleting.set(null);
          }}
        />
      </If>
    </>
  );
}
