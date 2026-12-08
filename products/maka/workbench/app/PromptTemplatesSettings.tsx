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
import type { GeneralSettingsOwner } from './generalSettingsState';
import { Icon } from './Icon';
import { tr } from './locale';
import { LoadingIndicator } from './Loading';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import {
  DEFAULT_PROMPT_TEMPLATE_PIN_ACTION,
  deletePromptTemplate,
  isPromptTemplatePinned,
  matchPromptTemplates,
  promptTemplateDetail,
  promptTemplatePinAction,
  upsertPromptTemplate,
  validatePromptTemplateDraft,
  type PromptTemplate,
  type PromptTemplatePinAction,
} from './promptTemplatesCore';
import { SettingsAnchor } from './SettingsAnchor';
import { SettingsEditor, SettingsField } from './SettingsField';
import {
  SettingsBody,
  SettingsButton,
  SettingsConfirm,
  SettingsDiscard,
  SettingsProblem,
  SettingsRow,
  SettingsSearch,
  SettingsSection,
  SettingsSegmented,
  SettingsSwitch,
} from './SettingsPage';
import { errorText, renderText } from './text';
import { C, captionTextStyle, fontSizes, fontWeights, lineWidth, PILL, radius } from './ui';

type TemplateDraft = {
  id: string | null;
  name: string;
  title: string;
  content: string;
  pinned: boolean;
  pinAction: PromptTemplatePinAction;
  original: {
    name: string;
    title: string;
    content: string;
    pinned: boolean;
    pinAction: PromptTemplatePinAction;
  } | null;
};

export function PromptTemplatesSettings(props: {
  owner: GeneralSettingsOwner;
  reservedSlashTriggers: () => ReadonlySet<string>;
  createTrigger?: () => number;
}) {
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

  const loaded = () => props.owner.facts() !== null;
  const all = () => props.owner.facts()?.promptTemplates ?? [];
  const filtered = () => matchPromptTemplates(all(), query());
  const loadFailure = () => (props.owner.facts() === null ? props.owner.loadError() : null);
  const saving = () => props.owner.busy();
  const blocked = () => props.owner.blocked();

  const openCreate = () => {
    if (!loaded() || blocked()) return;
    resetComposing();
    saveError.set(null);
    discarding.set(false);
    editor.set({
      id: null,
      name: '',
      title: '',
      content: '',
      pinned: false,
      pinAction: DEFAULT_PROMPT_TEMPLATE_PIN_ACTION,
      original: null,
    });
  };

  const openEdit = (template: PromptTemplate) => {
    resetComposing();
    saveError.set(null);
    discarding.set(false);
    const pinned = isPromptTemplatePinned(template);
    const pinAction = promptTemplatePinAction(template);
    editor.set({
      id: template.id,
      name: template.name,
      title: template.title,
      content: template.content,
      pinned,
      pinAction,
      original: {
        name: template.name,
        title: template.title,
        content: template.content,
        pinned,
        pinAction,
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

  const validation = () => {
    const draft = editor();
    if (!draft) return null;
    return validatePromptTemplateDraft(draft, all(), draft.id, props.reservedSlashTriggers());
  };

  const dirty = () => {
    const draft = editor();
    if (!draft) return false;
    if (!draft.original) {
      return (
        draft.name.trim().length > 0 ||
        draft.title.trim().length > 0 ||
        draft.content.trim().length > 0 ||
        draft.pinned
      );
    }
    const current = validation();
    const pinChanged =
      draft.pinned !== draft.original.pinned ||
      (draft.pinned && draft.pinAction !== draft.original.pinAction);
    return (
      (current?.name ?? draft.name.trim()) !== draft.original.name ||
      draft.title.trim() !== draft.original.title ||
      draft.content !== draft.original.content ||
      pinChanged
    );
  };

  const nameError = () => {
    const draft = editor();
    const result = validation();
    if (!draft || !result || !draft.name.trim()) return undefined;
    if (result.nameIssue === 'empty' || result.nameIssue === 'invalid') {
      return tr(
        'Use lowercase letters, numbers, dots, underscores, or hyphens, starting with a letter or number.',
      );
    }
    if (result.nameIssue === 'reserved') {
      return tr('/{name} is reserved by a built-in command.', { name: result.name });
    }
    if (result.nameIssue === 'duplicate') {
      return tr('A template named /{name} already exists.', { name: result.name });
    }
    return undefined;
  };

  const updateDraft = (
    patch: Partial<Pick<TemplateDraft, 'name' | 'title' | 'content' | 'pinned' | 'pinAction'>>,
  ) => {
    const draft = editor();
    if (!draft) return;
    saveError.set(null);
    editor.set({ ...draft, ...patch });
  };

  const closeEditorImmediately = () => {
    resetComposing();
    discarding.set(false);
    saveError.set(null);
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
    if (anyComposing()) return;
    requestCloseEditor();
  };

  const saveEditor = async () => {
    const draft = editor();
    const result = validation();
    if (!draft || !result?.valid || saving() || blocked()) return;
    saveError.set(null);
    try {
      const { templates } = upsertPromptTemplate(
        all(),
        {
          name: draft.name,
          title: draft.title,
          content: draft.content,
          pinned: draft.pinned,
          pinAction: draft.pinAction,
        },
        { id: draft.id, reservedTriggers: props.reservedSlashTriggers() },
      );
      const outcome = await props.owner.savePromptTemplates(templates);
      if (outcome.ok) {
        closeEditorImmediately();
      } else {
        saveError.set(
          renderText(errorText(outcome.reason, 'Could not load or save prompt templates.')),
        );
      }
    } catch (reason) {
      saveError.set(renderText(errorText(reason, 'Could not load or save prompt templates.')));
    }
  };

  const requestDeleteFromEditor = () => {
    const draft = editor();
    if (!draft?.id || saving() || blocked()) return;
    const current = all().find((item) => item.id === draft.id);
    if (!current) return;
    deleteError.set(null);
    deleting.set(current);
  };

  const confirmDelete = async () => {
    const target = deleting();
    if (!target || saving() || blocked()) return;
    deleteError.set(null);
    const next = deletePromptTemplate(all(), target.id);
    const outcome = await props.owner.savePromptTemplates(next);
    if (outcome.ok) {
      deleting.set(null);
      deleteError.set(null);
      if (editor()?.id === target.id) {
        closeEditorImmediately();
      }
    } else {
      deleteError.set(
        renderText(errorText(outcome.reason, 'Could not load or save prompt templates.')),
      );
    }
  };

  const discardName = () => {
    const normalized = validation()?.name;
    return normalized ? `/${normalized}` : tr('New template');
  };

  return (
    <>
      <SettingsBody>
        <If when={loadFailure() !== null}>
          <SettingsProblem
            message={renderText(
              errorText(loadFailure(), 'Could not load or save prompt templates.'),
            )}
            retry={() => props.owner.reloadPromptTemplates()}
          />
        </If>
        <If when={all().length > 0}>
          <SettingsSearch label={tr('Search templates')} value={query()} change={query.set} />
        </If>
        <SettingsAnchor id="prompt-templates">
          <SettingsSection title={tr('Prompt templates')}>
            <If when={!loaded() && props.owner.loading()}>
              <LoadingIndicator />
            </If>
            <Each of={filtered()} key={(item) => item.id}>
              {(item) => (
                <SettingsAnchor id={`prompt-template:${item().id}`}>
                  <SettingsRow
                    label={`/${item().name}`}
                    description={promptTemplateDetail(item())}
                    status={
                      props.reservedSlashTriggers().has(item().name)
                        ? tr('Conflicts with built-in command')
                        : undefined
                    }
                    trailing={
                      <If when={isPromptTemplatePinned(item())}>
                        <View
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 4,
                            paddingHorizontal: 7,
                            paddingVertical: 2,
                            borderRadius: radius(PILL),
                            backgroundColor: C.cardRaised,
                            borderWidth: lineWidth(),
                            borderColor: C.lineSoft,
                            flexShrink: 0,
                          }}
                        >
                          <Icon name="pin" size={11} color={C.accentText} />
                          <Text style={{ ...captionTextStyle, color: C.secondary }}>
                            {promptTemplatePinAction(item()) === 'insert'
                              ? tr('Pinned · Insert')
                              : tr('Pinned · Send')}
                          </Text>
                        </View>
                      </If>
                    }
                    accessibilityLabel={tr('Edit /{name}', { name: item().name })}
                    opens
                    onPress={() => openEdit(item())}
                  />
                </SettingsAnchor>
              )}
            </Each>
            <If when={loaded() && all().length === 0}>
              <SettingsRow label={tr('No prompt templates yet.')} tone="muted" />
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
          height={680}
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
            />
            <SettingsField
              label={tr('Title (optional)')}
              placeholder={tr('Code review')}
              value={editor()?.title ?? ''}
              change={(value) => updateDraft({ title: value })}
              composing={composingTitle.set}
              disabled={saving()}
            />
          </View>
          <View style={{ flex: 1, minHeight: 140, gap: 8 }}>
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
              value={editor()?.content ?? ''}
              change={(value) => updateDraft({ content: value })}
              composing={composingContent.set}
              disabled={saving()}
            />
          </View>
          <SettingsSection>
            <SettingsSwitch
              label={tr('Pin to Bot bar')}
              description={tr('Show as a quick shortcut in the Bot status bar.')}
              checked={Boolean(editor()?.pinned)}
              disabled={saving()}
              onPress={() => updateDraft({ pinned: !(editor()?.pinned ?? false) })}
            />
            <If when={Boolean(editor()?.pinned)}>
              <SettingsSegmented
                label={tr('Click action')}
                value={editor()?.pinAction ?? DEFAULT_PROMPT_TEMPLATE_PIN_ACTION}
                choices={[
                  { value: 'send', title: tr('Send directly') },
                  { value: 'insert', title: tr('Insert into input') },
                ]}
                disabled={saving()}
                change={(value) =>
                  updateDraft({ pinAction: value === 'insert' ? 'insert' : 'send' })
                }
              />
            </If>
          </SettingsSection>
          <If when={saveError() !== null}>
            <SettingsProblem message={saveError() ?? undefined} />
          </If>
          <DialogFooter>
            <If when={Boolean(editor()?.id)}>
              <SettingsButton
                label={tr('Delete')}
                tone="danger"
                disabled={saving() || blocked()}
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
              disabled={!validation()?.valid || !dirty() || saving() || blocked()}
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
          disabled={saving() || blocked()}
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
