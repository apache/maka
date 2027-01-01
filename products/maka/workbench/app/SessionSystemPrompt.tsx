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

import { cleanup, inputAction, signal, Text, View } from 'nsh';
import { LoadingState } from './Loading';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { SettingsEditor } from './SettingsField';
import { SettingsButton } from './SettingsPage';
import { useHost } from './host';
import { tr } from './locale';
import {
  SessionRevisionConflict,
  type SessionAction,
  type SessionActionTarget,
} from './sessionLifecycle';
import { createText, errorText } from './text';
import {
  FONT_SIZES,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';

type Form = {
  revision: number;
  original: string | null;
  draft: string;
};

type State =
  | { kind: 'unloaded' | 'loading' | 'failed' }
  | { kind: 'editing' | 'saving' | 'conflict' | 'reloading'; form: Form };

function normalizePrompt(value: string): string | null {
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

export function SessionSystemPrompt(props: {
  session: SessionActionTarget;
  current(): boolean;
  close(): void;
  change(action: SessionAction): Promise<void>;
}) {
  const host = useHost();
  const target = props.session;
  const state = signal<State>({ kind: 'unloaded' });
  const composing = signal(false);
  const error = createText();
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const current = () => alive && props.current();
  const form = () => {
    const value = state();
    return 'form' in value ? value.form : null;
  };
  const forms = () => {
    const value = state();
    return 'form' in value ? [value.form] : [];
  };
  const pending = () => state().kind === 'saving' || state().kind === 'reloading';
  const dirty = () => {
    const value = form();
    return value !== null && normalizePrompt(value.draft) !== value.original;
  };
  const load = async () => {
    const previous = state();
    if (
      !current() ||
      (previous.kind !== 'unloaded' && previous.kind !== 'failed' && previous.kind !== 'conflict')
    )
      return;
    const draft = form();
    state.set(draft ? { kind: 'reloading', form: draft } : { kind: 'loading' });
    error.set('');
    try {
      const result = await host.query('agent', 'systemPrompt', { sessionId: target.id });
      if (!current()) return;
      state.set({
        kind: 'editing',
        form: {
          revision: result.revision,
          original: result.prompt,
          draft: result.prompt ?? '',
        },
      });
    } catch (reason) {
      if (!current()) return;
      error.set(errorText(reason, 'Could not load session prompt.'));
      state.set(draft ? previous : { kind: 'failed' });
    }
  };
  const edit = (draft: string) => {
    const value = state();
    if (!current() || (value.kind !== 'editing' && value.kind !== 'conflict')) return;
    if (draft === value.form.draft) return;
    state.set({ ...value, form: { ...value.form, draft } });
  };
  const clear = () => {
    const value = state();
    if (!current() || (value.kind !== 'editing' && value.kind !== 'conflict')) return;
    if (value.form.draft.length === 0) return;
    state.set({ ...value, form: { ...value.form, draft: '' } });
  };
  const close = () => {
    if (current() && !pending() && !composing()) props.close();
  };
  const save = async () => {
    const value = state();
    if (!current() || value.kind !== 'editing' || !dirty()) return;
    state.set({ kind: 'saving', form: value.form });
    error.set('');
    try {
      await props.change({
        kind: 'system_prompt',
        session: { ...target, revision: value.form.revision },
        prompt: normalizePrompt(value.form.draft),
      });
      if (current()) props.close();
    } catch (reason) {
      if (!current()) return;
      error.set(errorText(reason, 'Could not save session prompt.'));
      state.set({
        kind: reason instanceof SessionRevisionConflict ? 'conflict' : 'editing',
        form: value.form,
      });
    }
  };
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  void load();
  return (
    <ModalDialog size="editor" height={800} onCancel={close}>
      <View style={{ gap: 8 }}>
        <DialogHeader title={tr('Session prompt')} />
        <Text
          style={[
            {
              fontSize: FONT_SIZES.secondary,
              lineHeight: theme().terminal ? 16 : 20,
              color: theme().surfaces.modal.foregrounds.muted,
            },
            { numberOfLines: 1 },
          ]}
        >
          {target.title || tr('Untitled conversation')}
        </Text>
      </View>
      <If when={state().kind === 'loading'}>
        <LoadingState />
      </If>
      <Each of={forms()} key={() => target.id}>
        {(value) => (
          <SettingsEditor
            label={tr('Session prompt')}
            value={value().draft}
            change={edit}
            composing={composing.set}
            disabled={pending()}
            autoFocus={!shared.isTouchIdiom()}
            selectedRange={{ start: 0 }}
          />
        )}
      </Each>
      <If when={error()}>
        <Text
          style={[
            {
              fontSize: FONT_SIZES.body,
              lineHeight: theme().terminal ? 16 : 20,
              color: resolveSurfaceStatusForeground(theme(), 'modal', 'danger'),
            },
            { userSelect: 'text' },
          ]}
        >
          {error()}
        </Text>
      </If>
      <DialogFooter>
        <Each of={forms()} key={() => target.id}>
          {(value) => (
            <SettingsButton
              label={tr('Clear')}
              tone="quiet"
              disabled={pending() || value().draft.length === 0}
              accessibilityLabel={tr('Clear session prompt')}
              onPress={inputAction(clear, null)}
            />
          )}
        </Each>
        <View style={{ flex: 1 }} />
        <If when={state().kind === 'failed' || state().kind === 'conflict'}>
          <SettingsButton
            label={state().kind === 'conflict' ? tr('Reload (discard edits)') : tr('Retry')}
            onPress={() => void load()}
          />
        </If>
        <SettingsButton
          label={tr('Cancel')}
          accessibilityLabel={tr('Cancel session prompt')}
          tone="quiet"
          disabled={pending()}
          onPress={close}
        />
        <SettingsButton
          label={state().kind === 'saving' ? tr('Saving…') : tr('Save')}
          accessibilityLabel={tr('Save session prompt')}
          tone="primary"
          disabled={state().kind !== 'editing' || !dirty()}
          onPress={() => void save()}
        />
      </DialogFooter>
    </ModalDialog>
  );
}
