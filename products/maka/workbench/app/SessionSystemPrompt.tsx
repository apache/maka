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

import { cleanup, inputAction, platform, signal, Text, View } from 'nsh';
import { Icon } from './Icon';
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
  Button,
  C,
  bodyTextStyle,
  captionTextStyle,
  controlDisabledStyle,
  controlStyle,
  lineWidth,
  menuDetailTextStyle,
  quietFocusStyle,
  radius,
} from './ui';

type Delivery = 'native' | 'external_forwarded' | 'external_unsupported';

type Form = {
  revision: number;
  original: string | null;
  draft: string;
  maxLength: number;
  delivery: Delivery;
};

type State =
  | { kind: 'unloaded' | 'loading' | 'failed' }
  | { kind: 'editing' | 'saving' | 'conflict' | 'reloading'; form: Form };

function normalizePrompt(value: string): string | null {
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

function trimmedCharCount(value: string): number {
  return Array.from(value.trim()).length;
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
  const charCount = () => {
    const value = form();
    return value ? trimmedCharCount(value.draft) : 0;
  };
  const tooLong = () => {
    const value = form();
    return value !== null && trimmedCharCount(value.draft) > value.maxLength;
  };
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
          maxLength: result.maxLength,
          delivery: result.delivery,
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
    if (!current() || value.kind !== 'editing' || !dirty() || tooLong()) return;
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
  void load();
  return (
    <ModalDialog size="editor" height={640} onCancel={close}>
      <View style={{ gap: 6 }}>
        <DialogHeader
          title={tr('Session prompt')}
          detail={tr('Applies only to this conversation. Leave empty to use default instructions.')}
        />
        <Text style={[{ ...captionTextStyle, color: C.muted }, { numberOfLines: 1 }]}>
          {target.title || tr('Untitled conversation')}
        </Text>
      </View>
      <If when={state().kind === 'loading'}>
        <LoadingState />
      </If>
      <Each of={forms()} key={() => target.id}>
        {(value) => (
          <>
            <If when={value().delivery !== 'native'}>
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'flex-start',
                  gap: 8,
                  paddingHorizontal: 12,
                  paddingVertical: 8,
                  backgroundColor: C.surface,
                  borderWidth: lineWidth(),
                  borderColor: C.lineSoft,
                  borderRadius: radius(8),
                }}
              >
                <Icon
                  name={value().delivery === 'external_unsupported' ? 'warning' : 'info'}
                  color={value().delivery === 'external_unsupported' ? C.warning : C.secondary}
                />
                <Text style={{ ...menuDetailTextStyle, color: C.secondary, flex: 1 }}>
                  {value().delivery === 'external_unsupported'
                    ? tr(
                        'This conversation uses an external executor that may ignore Maka session prompts. Switch to a native model to guarantee system prompt injection.',
                      )
                    : tr(
                        'This conversation uses an external CLI executor. Session prompt instructions are sent as Maka instructions rather than replacing the CLI’s built-in system prompt.',
                      )}
                </Text>
              </View>
            </If>
            <SettingsEditor
              label={tr('Session prompt')}
              placeholder={tr('Add instructions that apply only to this conversation…')}
              value={value().draft}
              change={edit}
              composing={composing.set}
              disabled={pending()}
              autoFocus={platform.idiom !== 'phone' && platform.idiom !== 'pad'}
            />
            <If when={tooLong() || charCount() > 0}>
              <Text
                style={{
                  ...menuDetailTextStyle,
                  color: tooLong() ? C.danger : C.muted,
                }}
              >
                {tooLong()
                  ? tr('Session prompt exceeds the {limit}-character limit.', {
                      limit: value().maxLength,
                    })
                  : String(charCount()) + ' / ' + String(value().maxLength)}
              </Text>
            </If>
          </>
        )}
      </Each>
      <If when={error()}>
        <Text style={[{ ...bodyTextStyle, color: C.danger }, { userSelect: 'text' }]}>
          {error()}
        </Text>
      </If>
      <DialogFooter>
        <Each of={forms()} key={() => target.id}>
          {(value) => (
            <Button
              disabled={pending() || value().draft.length === 0}
              accessibilityLabel={tr('Clear session prompt')}
              onPress={inputAction(clear, null)}
              style={controlStyle()}
              focusStyle={quietFocusStyle()}
              disabledStyle={controlDisabledStyle}
            >
              <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Clear')}</Text>
            </Button>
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
          disabled={state().kind !== 'editing' || !dirty() || tooLong()}
          onPress={() => void save()}
        />
      </DialogFooter>
    </ModalDialog>
  );
}
