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

import { cleanup, keymap, Scroll, signal, Text, untracked, View, type Signal } from 'nsh';
import { InlineCallout } from '../../../../products/maka/workbench/app/Feedback';
import type { Host, Output } from '../../../../products/maka/workbench/app/host';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../products/maka/workbench/app/locale';
import { settingsValue } from '../../../../products/maka/workbench/app/settingsOperations';
import { getToastStore } from '../../../../products/maka/workbench/app/toastStore';
import { WorkbenchInput as Input } from '../../../../products/maka/workbench/app/WorkbenchInput';
import {
  Button,
  compositeOver,
  FONT_SIZES,
  FONT_WEIGHTS,
  IconButton,
  lookRadius,
  resolveReadableToneAcross,
  useResolvedTheme,
} from '@maka-agent/ui';
import {
  buildCapturedNotePayload,
  type CaptureDraftState,
  type CaptureSaveAction,
  clearCaptureDraftIfUnchanged,
  createEmptyCaptureDraft,
  DEFAULT_CAPTURE_FOLDER,
  hasCaptureDraftContent,
  MAX_NOTE_TITLE_LENGTH,
  resolveInitialCaptureDraft,
} from '../notes';

type NoteDocument = NonNullable<Output<'notes', 'read'>['note']>;

export interface QuickNoteCapturePanelProps {
  readonly host: Host;
  readonly draft: Signal<CaptureDraftState>;
  readonly savingAction: Signal<CaptureSaveAction>;
  readonly initialTitle?: string;
  readonly folders: () => readonly string[];
  readonly back: () => void;
  readonly close: () => void;
  readonly openStageUri?: (uri: string) => Promise<boolean>;
}

export function QuickNoteCapturePanel(props: QuickNoteCapturePanelProps) {
  if (untracked(props.savingAction) === null) {
    const seeded = resolveInitialCaptureDraft(untracked(props.draft), props.initialTitle);
    if (seeded !== untracked(props.draft)) {
      props.draft.set(seeded);
    }
  }

  const savingAction = props.savingAction;
  const errorMessage = signal<string | null>(null);
  let alive = true;

  cleanup(() => {
    alive = false;
  });

  const saving = () => savingAction() !== null;
  const title = () => props.draft().title;
  const body = () => props.draft().body;
  const folder = () => props.draft().folder;
  const tags = () => props.draft().tags;

  const patchDraft = (patch: Partial<CaptureDraftState>) => {
    props.draft.set({ ...untracked(props.draft), ...patch });
  };

  const canSave = () => title().trim().length > 0 && !saving();
  const canClear = () => hasCaptureDraftContent(props.draft()) && !saving();

  const discardDraft = () => {
    if (saving()) return;
    props.draft.set(createEmptyCaptureDraft());
    errorMessage.set(null);
  };

  const submit = async (openAfter: boolean) => {
    if (untracked(savingAction) !== null) return;
    const snapshot = untracked(props.draft);
    const payload = buildCapturedNotePayload({
      title: snapshot.title,
      body: snapshot.body,
      folder: snapshot.folder,
      tags: snapshot.tags,
    });
    if (!payload.ok) {
      if (payload.error === 'empty-title') {
        errorMessage.set(tr('Enter a note title.'));
      } else if (payload.error === 'title-too-long') {
        errorMessage.set(tr('Note title is too long.'));
      } else {
        errorMessage.set(tr('Invalid folder path.'));
      }
      return;
    }
    errorMessage.set(null);
    savingAction.set(openAfter ? 'open' : 'save');
    try {
      const attempt = await props.host.mutation('notes', 'create', {
        id: payload.id,
        title: payload.title,
        content: payload.content,
      });
      const out = settingsValue(attempt.reply) as { note?: NoteDocument } | undefined;
      const created = out?.note;
      if (!created) throw new Error(tr('Could not create note'));
      // Clear plugin-level draft only if it still matches the submitted snapshot.
      const currentDraft = untracked(props.draft);
      const nextDraft = clearCaptureDraftIfUnchanged(currentDraft, snapshot);
      if (nextDraft !== currentDraft) {
        props.draft.set(nextDraft);
      }
      if (!alive) return;
      if (openAfter) {
        let opened = false;
        try {
          opened = props.openStageUri ? await props.openStageUri(created.uri) : false;
        } catch {
          opened = false;
        }
        if (!opened) {
          // Launcher may already be closed by openMainStageUri (alive === false):
          // surface a main-window toast unconditionally, plus inline error if still mounted.
          const msg = tr('Note saved, but it could not be opened.');
          getToastStore().show({ tone: 'warning', message: msg });
          if (alive) errorMessage.set(msg);
        }
      } else {
        props.close();
      }
    } catch (reason) {
      const msg = reason instanceof Error ? reason.message : tr('Could not create note');
      if (alive) {
        errorMessage.set(msg);
      } else {
        getToastStore().show({ tone: 'danger', message: msg });
      }
    } finally {
      // Single-flight plugin-scoped save state must always reset even if the panel unmounted in flight.
      savingAction.set(null);
    }
  };

  cleanup(
    keymap.bind(
      'escape',
      () => {
        if (!saving()) props.back();
      },
      { when: 'always' },
    ),
  );
  cleanup(
    keymap.bind(
      'mod+enter',
      () => {
        if (canSave()) void submit(true);
      },
      { when: 'always' },
    ),
  );

  const suggestedFolders = () => props.folders();

  const theme = () => useResolvedTheme();
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const bodyStyle = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 24,
  });
  const secondaryStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const fieldLabelStyle = () => ({
    ...captionStyle(),
    color: theme().surfaces.sheet.foregrounds.muted,
    fontWeight: FONT_WEIGHTS.medium,
  });
  const fieldBoxStyle = () => ({
    backgroundColor: theme().surfaces.panel.background,
    borderWidth: theme().geometry.lineWidth,
    borderColor: theme().colors.lineSoft,
    borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
    paddingHorizontal: 10,
    color: theme().surfaces.panel.foregrounds.text,
  });
  const inputFocusStyle = () => ({ borderColor: theme().colors.accent });
  const disabledStyle = () =>
    theme().terminal ? { backgroundColor: theme().colors.background } : { opacity: 0.5 };

  return (
    <View
      testID="quick-note-capture-panel"
      style={{
        width: '100%',
        flexDirection: 'column',
        flexShrink: 1,
        minHeight: 0,
        backgroundColor: theme().surfaces.sheet.background,
      }}
    >
      {/* Header */}
      <View
        style={{
          height: 44,
          paddingHorizontal: 12,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          flexShrink: 0,
          borderBottomWidth: theme().geometry.lineWidth,
          borderColor: theme().colors.lineSoft,
        }}
      >
        <IconButton
          size="sm"
          surface="panel"
          icon="back"
          label={tr('Back')}
          disabled={saving()}
          onPress={() => {
            if (!saving()) props.back();
          }}
          style={theme().terminal ? { width: 32, minHeight: 16, height: 16 } : undefined}
        />
        <Icon name="note" size={15} color={theme().surfaces.sheet.foregrounds.accentText} />
        <Text
          style={{
            ...secondaryStyle(),
            fontWeight: FONT_WEIGHTS.semibold,
            color: theme().surfaces.sheet.foregrounds.text,
            flex: 1,
          }}
        >
          {tr('Quick capture')}
        </Text>
      </View>

      {/* Scrollable form body so footer actions are never clipped under QuickToolPanel's 560px ceiling */}
      <Scroll testID="quick-capture-scroll" style={{ flexShrink: 1, minHeight: 0 }}>
        <View style={{ padding: 14, gap: 10 }}>
          <View style={{ gap: 4 }}>
            <Text style={fieldLabelStyle()}>{tr('Title')}</Text>
            <Input
              testID="quick-capture-title"
              value={title()}
              disabled={saving()}
              onChange={({ value }) => {
                if (saving()) return;
                patchDraft({ title: value.slice(0, MAX_NOTE_TITLE_LENGTH) });
                if (errorMessage()) errorMessage.set(null);
              }}
              placeholder={tr('Note title')}
              autoFocus
              focusStyle={inputFocusStyle()}
              style={{
                ...fieldBoxStyle(),
                ...bodyStyle(),
                height: 34,
                paddingVertical: 6,
              }}
            />
          </View>

          <View style={{ gap: 4 }}>
            <Text style={fieldLabelStyle()}>{tr('Content')}</Text>
            <Input
              testID="quick-capture-body"
              value={body()}
              disabled={saving()}
              onChange={({ value }) => {
                if (saving()) return;
                patchDraft({ body: value });
              }}
              placeholder={tr('Write note content in Markdown…')}
              multiline
              focusStyle={inputFocusStyle()}
              style={{
                ...fieldBoxStyle(),
                ...secondaryStyle(),
                height: 132,
                paddingVertical: 8,
              }}
            />
          </View>

          <View style={{ flexDirection: 'row', gap: 10 }}>
            <View style={{ flex: 1, minWidth: 0, gap: 4 }}>
              <Text style={fieldLabelStyle()}>{tr('Folder')}</Text>
              <Input
                testID="quick-capture-folder"
                value={folder()}
                disabled={saving()}
                onChange={({ value }) => {
                  if (saving()) return;
                  patchDraft({ folder: value });
                  if (errorMessage()) errorMessage.set(null);
                }}
                placeholder={tr('Default: inbox (e.g. projects/wiki)')}
                focusStyle={inputFocusStyle()}
                style={{
                  ...fieldBoxStyle(),
                  ...captionStyle(),
                  height: 30,
                  paddingVertical: 5,
                }}
              />
            </View>

            <View style={{ flex: 1, minWidth: 0, gap: 4 }}>
              <Text style={fieldLabelStyle()}>{tr('Tags')}</Text>
              <Input
                testID="quick-capture-tags"
                value={tags()}
                disabled={saving()}
                onChange={({ value }) => {
                  if (saving()) return;
                  patchDraft({ tags: value });
                }}
                placeholder={tr('Optional tags (comma-separated)')}
                focusStyle={inputFocusStyle()}
                style={{
                  ...fieldBoxStyle(),
                  ...captionStyle(),
                  height: 30,
                  paddingVertical: 5,
                }}
              />
            </View>
          </View>

          <If when={suggestedFolders().length > 1}>
            <View style={{ flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap', gap: 6 }}>
              <Each of={suggestedFolders()} key={(item) => item}>
                {(item) => {
                  const selected = () => {
                    const current =
                      folder()
                        .trim()
                        .replace(/^\/+|\/+$/g, '') || DEFAULT_CAPTURE_FOLDER;
                    return current === item();
                  };
                  return (
                    <Button
                      emphasis="bare"
                      surface="panel"
                      accessibilityLabel={item()}
                      disabled={saving()}
                      onPress={() => {
                        if (saving()) return;
                        patchDraft({ folder: selected() ? DEFAULT_CAPTURE_FOLDER : item() });
                        if (errorMessage()) errorMessage.set(null);
                      }}
                      style={[
                        {
                          minHeight: 22,
                          height: 22,
                          paddingHorizontal: 8,
                          paddingVertical: 0,
                          borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 6),
                          backgroundColor: selected()
                            ? theme().states.selected
                            : theme().surfaces.panel.background,
                          borderWidth: theme().geometry.lineWidth,
                          borderColor: selected() ? theme().colors.accent : theme().colors.lineSoft,
                          alignItems: 'center',
                          justifyContent: 'center',
                        },
                        saving() ? disabledStyle() : undefined,
                      ]}
                    >
                      <Text
                        style={{
                          fontSize: FONT_SIZES.small,
                          color: selected()
                            ? resolveReadableToneAcross(
                                theme().colors.accent,
                                [
                                  compositeOver(
                                    theme().states.selected,
                                    theme().surfaces.sheet.background,
                                  ),
                                  compositeOver(
                                    theme().states.selected,
                                    theme().surfaces.panel.background,
                                  ),
                                ],
                                theme(),
                              )
                            : theme().surfaces.panel.foregrounds.secondary,
                        }}
                      >
                        {item()}
                      </Text>
                    </Button>
                  );
                }}
              </Each>
            </View>
          </If>

          <If when={errorMessage() !== null}>
            <InlineCallout
              tone="danger"
              message={errorMessage()!}
              onDismiss={() => errorMessage.set(null)}
            />
          </If>
        </View>
      </Scroll>

      {/* Footer actions */}
      <View
        style={{
          height: 46,
          paddingHorizontal: 14,
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 8,
          flexShrink: 0,
          borderTopWidth: theme().geometry.lineWidth,
          borderColor: theme().colors.lineSoft,
        }}
      >
        <View style={{ flexDirection: 'row', alignItems: 'center' }}>
          <If when={hasCaptureDraftContent(props.draft())}>
            <Button
              emphasis="quiet"
              surface="panel"
              size="sm"
              label={tr('Clear')}
              disabled={!canClear()}
              onPress={discardDraft}
            />
          </If>
        </View>

        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
          <Button
            emphasis="default"
            surface="panel"
            size="sm"
            label={tr('Save')}
            disabled={!canSave()}
            loading={savingAction() === 'save'}
            onPress={() => void submit(false)}
          />
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <Button
              emphasis="primary"
              surface="panel"
              size="sm"
              label={tr('Save and open')}
              disabled={!canSave()}
              loading={savingAction() === 'open'}
              onPress={() => void submit(true)}
            />
            <Text
              style={{
                ...captionStyle(),
                color: theme().surfaces.sheet.foregrounds.muted,
              }}
            >
              {keymap.label('mod+enter')}
            </Text>
          </View>
        </View>
      </View>
    </View>
  );
}
