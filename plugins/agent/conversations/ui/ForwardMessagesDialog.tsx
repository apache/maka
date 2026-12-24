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

import { cleanup, computed, Scroll, signal, Text, View } from 'nsh';
import type { QuoteRef } from '../../../../packages/plugin-sdk/src/index.js';
import { ChoiceIndicator } from '../../../../products/maka/workbench/app/ChoiceIndicator';
import { useHost } from '../../../../products/maka/workbench/app/host';
import { readOriginal } from '../../../../products/maka/workbench/app/MessageCopy';
import { MessageQuotes } from '../../../../products/maka/workbench/app/MessageQuotes';
import {
  MessageSelectionBar,
  type MessageBatchExportController,
} from '../../../../products/maka/workbench/app/MessageSelectionBar';
import { LoadingIndicator } from '../../../../products/maka/workbench/app/Loading';
import { tr } from '../../../../products/maka/workbench/app/locale';
import {
  DialogFooter,
  DialogHeader,
  ModalDialog,
} from '../../../../products/maka/workbench/app/ModalDialog';
import { createText, errorText, message } from '../../../../products/maka/workbench/app/text';
import {
  ActionButton,
  bodyTextStyle,
  Button,
  C,
  captionTextStyle,
  radius,
} from '../../../../products/maka/workbench/app/ui';
import { prepareForward, type ForwardTarget, type SelectedItem } from './forwardMessages';

export function ConversationSelectionBar(props: {
  controller: MessageBatchExportController;
  enabled: boolean;
  sessionId: string;
  title(): string | null;
  through(): number;
  collect(ids: ReadonlySet<string>): readonly SelectedItem[];
  targets(sourceId: string): readonly ForwardTarget[];
}) {
  const host = useHost();
  const selection = props.controller.selection;
  const forwarding = signal<ReadonlySet<string> | null>(null);
  const open = () => forwarding.set(selection.selectedIds());
  const close = () => forwarding.set(null);
  const current = () => props.enabled && forwarding() === selection.selectedIds();
  const prepare = (active: () => boolean) => {
    const ids = selection.selectedIds();
    return prepareForward(
      props.collect(ids),
      ids.size,
      {
        sessionId: props.sessionId,
        sessionName: props.title() || tr('Untitled conversation'),
        through: props.through(),
        capturedAt: Date.now(),
        user: tr('You'),
        assistant: tr('Assistant'),
        countLabel: tr('messageExport.cardMessageCount', { count: ids.size }),
      },
      (original, preview) => readOriginal(host, original, active, preview),
      active,
    );
  };
  return (
    <>
      <MessageSelectionBar
        controller={props.controller}
        onForward={props.enabled ? open : undefined}
      />
      <If when={current()}>
        <ForwardMessagesDialog
          targets={() => props.targets(props.sessionId)}
          prepare={prepare}
          close={close}
          complete={() => {
            if (current()) selection.exit();
            close();
          }}
        />
      </If>
    </>
  );
}

function ForwardMessagesDialog(props: {
  targets(): readonly ForwardTarget[];
  prepare(current: () => boolean): ReturnType<typeof prepareForward>;
  close(): void;
  complete(): void;
}) {
  const targets = computed(props.targets);
  const initial = targets();
  const selected = signal<ForwardTarget | null>(initial.length === 1 ? initial[0] : null);
  const quotes = signal<QuoteRef[]>([]);
  let card: QuoteRef | undefined;
  const error = createText();
  const state = signal<'loading' | 'ready' | 'saving' | 'failed'>('loading');
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const close = () => {
    if (state() !== 'saving') props.close();
  };
  const load = async () => {
    try {
      const result = await props.prepare(() => alive);
      if (!alive || result.kind === 'cancelled') return;
      if (result.kind === 'failed') {
        error.set(message(result.reason));
        state.set('failed');
        return;
      }
      card = result.quote;
      quotes.set(result.preview);
      state.set('ready');
    } catch (reason) {
      if (!alive) return;
      error.set(errorText(reason, 'Could not quote the message.'));
      state.set('failed');
    }
  };
  void load();

  const destination = () => {
    const target = selected();
    return target && targets().includes(target) ? target : null;
  };
  const submit = async () => {
    const target = destination();
    if (!alive || !target || !card || state() !== 'ready' || !props.targets().includes(target))
      return;
    state.set('saving');
    error.set('');
    try {
      const result = await target.forwardDraftQuotes(card);
      if (!alive) return;
      if (result !== 'saved') {
        error.set(
          message(
            result === 'full'
              ? 'Too many quotes'
              : 'Selected text exceeds 64 KiB. Select fewer messages.',
          ),
        );
        state.set('ready');
        return;
      }
      const focus = props.targets().includes(target);
      props.complete();
      if (focus) target.focus();
    } catch (reason) {
      if (!alive) return;
      error.set(errorText(reason, 'Could not save the draft.'));
      state.set('failed');
    }
  };

  const title = (target: ForwardTarget) => target.title() || tr('Untitled conversation');
  const label = (target: ForwardTarget) =>
    targets().some((other) => other !== target && title(other) === title(target))
      ? `${title(target)} · ${target.sessionId.slice(-6)}`
      : title(target);
  return (
    <ModalDialog size="form" onCancel={close} accessibilityLabel={tr('Forward to conversation')}>
      <DialogHeader title={tr('Forward to conversation')} />
      <If when={state() === 'loading'}>
        <LoadingIndicator label={tr('Reading original message…')} />
      </If>
      <If when={state() === 'ready' || state() === 'saving'}>
        <Scroll style={{ maxHeight: 400, flexShrink: 1, minHeight: 0 }}>
          <View style={{ gap: 12 }}>
            <If when={state() === 'ready' && targets().length === 0}>
              <Text style={{ ...bodyTextStyle, color: C.secondary }}>
                {tr('Open another conversation to the side to add quotes to its draft.')}
              </Text>
            </If>
            <Each of={targets()} key={(target) => target.sessionId}>
              {(target) => (
                <Button
                  surface="quiet"
                  accessibilityLabel={label(target())}
                  selected={selected() === target()}
                  disabled={state() === 'saving'}
                  onPress={() => {
                    selected.set(target());
                    error.set('');
                  }}
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 10,
                    padding: 10,
                    borderRadius: radius(10),
                  }}
                >
                  <ChoiceIndicator kind="radio" checked={selected() === target()} />
                  <Text style={{ ...bodyTextStyle, flex: 1, color: C.text, numberOfLines: 2 }}>
                    {label(target())}
                  </Text>
                </Button>
              )}
            </Each>
            <Text style={{ ...captionTextStyle, color: C.muted }}>
              {tr('messageExport.selectedCount', { count: quotes().length })}
            </Text>
            <MessageQuotes quotes={quotes} />
          </View>
        </Scroll>
      </If>
      <If when={error()}>
        <Text style={{ ...bodyTextStyle, color: C.danger }}>{error()}</Text>
      </If>
      <DialogFooter>
        <ActionButton
          label={state() === 'failed' ? tr('Close') : tr('Cancel')}
          tone="quiet"
          disabled={state() === 'saving'}
          onPress={close}
        />
        <If when={state() !== 'failed'}>
          <ActionButton
            label={tr('Add to draft')}
            tone="primary"
            loading={state() === 'saving'}
            disabled={state() !== 'ready' || !destination()}
            onPress={() => void submit()}
          />
        </If>
      </DialogFooter>
    </ModalDialog>
  );
}
