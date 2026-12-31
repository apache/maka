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

import { errorText, message as uiMessage, renderText, type UiText } from './text';
import { tr } from './locale';
import { cleanup, computed, effect, inputAction, Scroll, signal, Text, View } from 'nsh';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { keymap } from 'nsh';
import { Clipboard } from 'nsh';
import { platform } from 'nsh';
import { hasOpenModalSurface } from './ModalDialog';
import type {
  AgentQueueAction,
  AgentQueueMessageResult,
} from '../../../../packages/plugin-sdk/src/index.js';
import type {
  ComposerSendStatus,
  ComposerSession,
} from '../../../../packages/plugin-sdk/src/composer-view.js';
import { queueOrder, visibleQueuedEntries, type QueueMove } from './queueOrder';
import { PendingMessage } from './PendingMessage';
import {
  Button,
  FONT_SIZES,
  PILL,
  Tooltip,
  resolveControlStyle,
  resolveFocusRingStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';
const theme = () => useResolvedTheme();
const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const bodyStyleOf = (t: ResolvedTheme) => ({
  fontSize: FONT_SIZES.body,
  lineHeight: t.terminal ? 16 : 20,
});
const captionStyleOf = (t: ResolvedTheme) => ({
  fontSize: FONT_SIZES.secondary,
  lineHeight: t.terminal ? 16 : 20,
});
const renderTip = (get: () => string | undefined) => {
  const v = get();
  return v ? <Tooltip content={v} /> : undefined;
};
import { Icon } from './Icon';

type RowAction = {
  sessionId: string;
  revision: number;
  messageId: string;
  kind: 'edit' | 'retract' | 'promote';
};
type Review = Extract<AgentQueueMessageResult, { kind: 'ready' }>;
type Editing = {
  messageId: string;
  revision: number;
  text: string;
  hasAttachments: boolean;
  quotes: Review['quotes'];
};

function hasContent(edit: Editing): boolean {
  return !!edit.text.trim() || edit.hasAttachments || edit.quotes.length > 0;
}

function quotePreview(quotes: Review['quotes']): string {
  return quotes
    .map(({ text, note }) => {
      const excerpt = text.length > 240 ? text.slice(0, 240) + '…' : text;
      return note ? `> ${excerpt}\n${note}` : excerpt;
    })
    .join('\n\n');
}
const actionStyle = () =>
  ({
    ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
    width: 32,
    height: 32,
    paddingHorizontal: 8,
    alignItems: 'center',
    justifyContent: 'center',
    borderRadius: resolveThemeNominalRadius(theme(), PILL),
  }) as const;

// Queue content belongs to the existing Host watch. Only an uncommitted inline
// edit and the current action's receipt/observation fence are local to this view.
export function createMessagesDock(
  session: Pick<
    ComposerSession,
    'queue' | 'sends' | 'connected' | 'retrySend' | 'editSend' | 'checkSend' | 'dismissSend'
  >,
  height: () => number,
) {
  const queue = session.queue;
  const connected = session.connected;
  const order = computed(() => queueOrder(queue.snapshot()));
  const sends = computed(() => session.sends());
  const items = computed(() => visibleQueuedEntries(queue.snapshot()));
  type Message =
    | { kind: 'send'; id: string; status: ComposerSendStatus }
    | { kind: 'queued'; id: string; entry: ReturnType<typeof items>[number] };
  const messages = computed<Message[]>(() => [
    ...sends().map((status) => ({ kind: 'send' as const, id: `send/${status.id}`, status })),
    ...items().map((entry) => ({
      kind: 'queued' as const,
      id: `queued/${entry.messageId}`,
      entry,
    })),
  ]);
  const problems = computed(() =>
    sends().filter((item) => item.state === 'failed' || item.state === 'unknown'),
  );
  const editing = signal<Editing | null>(null);
  const composing = signal(false);
  const review = signal<Review | null>(null);
  const busy = signal<{ through: number | null } | null>(null);
  const notice = signal<{ text: UiText; messageId?: string }>({ text: '' });
  const setError = (text: UiText, messageId?: string) => notice.set({ text, messageId });
  const error = computed(() => {
    const { text, messageId } = notice();
    return messageId && !items().some((row) => row.messageId === messageId) ? '' : renderText(text);
  });
  const copied = signal<string | null>(null);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  effect(() => {
    const pending = busy();
    if (pending?.through != null && (queue.snapshot()?.revision ?? -1) >= pending.through)
      busy.set(null);
  });
  const entry = (messageId: string) => items().find((row) => row.messageId === messageId);
  const revision = () => queue.snapshot()?.revision ?? -1;
  const report = (reason: unknown) => {
    if (alive) setError(errorText(reason, 'Could not update the message queue.'));
  };
  const changedMessage = () =>
    editing()
      ? uiMessage('The queue changed. Your edit is kept; review the current message.')
      : uiMessage('The queue changed. Select the current message again.');
  const missingMessage = () =>
    editing()
      ? uiMessage('This message is no longer queued. Your edit is kept.')
      : uiMessage('This message is no longer queued.');
  const change = async (expectedRevision: number, edit: AgentQueueAction) => {
    if (!alive || !connected() || busy()) return false;
    const promoting = edit.kind === 'promote' ? edit.messageId : undefined;
    if (expectedRevision !== revision()) {
      setError(changedMessage(), promoting);
      return false;
    }
    busy.set({ through: null });
    setError('');
    try {
      const result = await queue.change(expectedRevision, edit);
      if (!alive) return false;
      if (result.kind === 'committed') {
        // Keep the row action pending until the original watch observes this
        // receipt. A successful receipt never supplies a replacement queue.
        busy.set(revision() >= result.revision ? null : { through: result.revision });
        return true;
      }
      busy.set(null);
      setError(
        result.kind === 'revision_conflict'
          ? changedMessage()
          : result.reason === 'execution_changed'
            ? uiMessage('This turn cannot accept this message right now. It remains queued.')
            : result.reason === 'not_running'
              ? uiMessage('No turn is running. This message remains queued.')
              : result.reason === 'missing' || result.reason === 'in_flight'
                ? missingMessage()
                : uiMessage('The Host did not accept this queue change.'),
        promoting,
      );
    } catch (reason) {
      if (alive) busy.set(null);
      report(reason);
    }
    return false;
  };
  const read = async (messageId: string, expectedRevision: number) => {
    if (!alive || !connected() || busy()) return null;
    busy.set({ through: null });
    setError('');
    try {
      const result = await queue.read(messageId, expectedRevision);
      if (!alive) return null;
      if (result.kind === 'ready' && result.revision === revision() && entry(messageId))
        return result;
      setError(
        result.kind === 'missing'
          ? missingMessage()
          : uiMessage('The queue changed. Select Edit or Review again for its current message.'),
      );
    } catch (reason) {
      report(reason);
    } finally {
      if (alive) busy.set(null);
    }
    return null;
  };
  const move = (request: QueueMove) => {
    if (!alive || !connected() || busy() || editing()) return;
    const action = order().move(request);
    if (!action) return setError(changedMessage());
    void change(request.revision, action);
  };
  const act = async (request: RowAction) => {
    if (!alive || !connected() || request.sessionId !== queue.sessionId || busy()) return;
    const row = entry(request.messageId);
    if (!row) {
      setError(missingMessage(), request.kind === 'promote' ? request.messageId : undefined);
      return;
    }
    const currentRevision = revision();
    if (request.kind === 'edit') {
      const result = await read(row.messageId, currentRevision);
      if (result && alive) {
        review.set(null);
        composing.set(false);
        editing.set({
          messageId: row.messageId,
          revision: result.revision,
          text: result.message,
          hasAttachments: result.hasAttachments,
          quotes: result.quotes,
        });
      }
    } else {
      await change(currentRevision, { kind: request.kind, messageId: row.messageId });
    }
  };
  const save = async () => {
    const edit = editing();
    if (composing() || !edit || !hasContent(edit)) return;
    if (
      await change(edit.revision, { kind: 'update', messageId: edit.messageId, message: edit.text })
    ) {
      if (alive && editing()?.messageId === edit.messageId) {
        editing.set(null);
        review.set(null);
      }
    }
  };
  const cancel = () => {
    if (!busy()) {
      editing.set(null);
      composing.set(false);
      review.set(null);
      setError('');
    }
  };
  const reviewLatest = async () => {
    const edit = editing();
    if (!edit) return;
    const latest = await read(edit.messageId, revision());
    if (alive && latest && editing()?.messageId === edit.messageId) review.set(latest);
  };
  const resolveReview = (useLatest: boolean) => {
    const edit = editing();
    const latest = review();
    if (!edit || !latest || latest.revision !== revision()) {
      setError(uiMessage('The queue changed again. Review its current message before saving.'));
      return;
    }
    editing.set({
      messageId: edit.messageId,
      revision: latest.revision,
      text: useLatest ? latest.message : edit.text,
      hasAttachments: latest.hasAttachments,
      quotes: latest.quotes,
    });
    review.set(null);
    setError('');
  };
  const copyEdit = async () => {
    const text = editing()?.text;
    if (text !== undefined) {
      try {
        await Clipboard.writeText(text);
        if (alive) copied.set(text);
      } catch (reason) {
        report(reason);
      }
    }
  };
  const rowHeight = () => (theme().terminal ? 32 : 40);
  const readerHeight = height;
  const clearError = () => {
    if (alive) setError('');
  };
  const canDismissAll = computed(
    () =>
      items().length === 0 &&
      editing() === null &&
      busy() === null &&
      (sends().length > 0
        ? sends().every((item) => !item.busy && item.state === 'failed')
        : connected() && !!error()),
  );
  const dismissAll = () => {
    if (!alive || !canDismissAll()) return;
    setError('');
    for (const item of sends()) {
      if (!item.busy && item.state === 'failed') void session.dismissSend(item.id);
    }
  };
  const feedback = () => (
    <>
      <If when={busy()}>
        <Text
          style={{ ...captionStyleOf(theme()), paddingHorizontal: 12, color: theme().colors.muted }}
        >
          {tr('Updating queue…')}
        </Text>
      </If>
      <If when={connected() && error()}>
        <View style={{ padding: 12, flexDirection: 'row', alignItems: 'center', gap: 8 }}>
          <Text
            style={[
              { ...captionStyleOf(theme()), flex: 1, color: theme().colors.danger },
              { userSelect: 'text' },
            ]}
          >
            {error()}
          </Text>
          <If when={editing() === null}>
            <Button
              emphasis="quiet"
              accessibilityLabel={tr('Dismiss error')}
              tooltip={renderTip(() => tr('Dismiss error'))}
              onPress={inputAction(clearError, null)}
              style={actionStyle()}
              focusStyle={resolveFocusRingStyle(theme())}
            >
              <Icon name="close" color={theme().colors.muted} />
            </Button>
          </If>
        </View>
      </If>
    </>
  );
  return {
    shown: () =>
      messages().length > 0 || editing() !== null || busy() !== null || (connected() && !!error()),
    dismiss: () => (canDismissAll() ? dismissAll : null),
    dismissLabel: () => (sends().length > 0 ? tr('Dismiss messages') : tr('Dismiss error')),
    summary: () =>
      problems().length
        ? tr('{count} · {problems} to review', {
            count: messages().length,
            problems: problems().length,
          })
        : String(messages().length),
    preview: () =>
      problems()[0]?.detail ||
      (connected() && error()) ||
      (editing()
        ? tr('Edit queued message')
        : busy()
          ? tr('Updating queue…')
          : sends()[0]?.detail || items()[0]?.preview || ''),
    problem: () => problems().length > 0 || (connected() && !!error()),
    content: () => (
      <View style={{ minHeight: 0, flexShrink: 1 }}>
        <If when={editing() === null}>
          <If when={messages().length > 0}>
            <Scroll
              accessibilityLabel={tr('Messages')}
              style={{ maxHeight: height(), minHeight: 0, flexShrink: 1, flexGrow: 0 }}
            >
              <Each of={sends()} key={(status) => status.id}>
                {(status) => <PendingMessage session={session} message={status()} />}
              </Each>
              <Each of={items()} key={(entry) => entry.messageId}>
                {(row) => {
                  const number = () =>
                    items().findIndex((item) => item.messageId === row().messageId) + 1;
                  const moveButton = (direction: -1 | 1) => (
                    <Button
                      emphasis="quiet"
                      accessibilityLabel={
                        direction < 0
                          ? tr('Move {name} up', { name: row().preview || number() })
                          : tr('Move {name} down', { name: row().preview || number() })
                      }
                      tooltip={renderTip(() => (direction < 0 ? tr('Move up') : tr('Move down')))}
                      disabled={
                        !connected() ||
                        busy() !== null ||
                        editing() !== null ||
                        !order().canMove(row().messageId, direction)
                      }
                      disabledStyle={{ opacity: 0.4 }}
                      onPress={inputAction(move, {
                        messageId: row().messageId,
                        direction,
                        revision: revision(),
                      })}
                      style={actionStyle()}
                      focusStyle={resolveFocusRingStyle(theme())}
                    >
                      <Icon name={direction < 0 ? 'up' : 'down'} color={theme().colors.muted} />
                    </Button>
                  );
                  const request = (kind: RowAction['kind']): RowAction => ({
                    sessionId: queue.sessionId,
                    revision: revision(),
                    messageId: row().messageId,
                    kind,
                  });
                  return (
                    <View
                      style={{
                        height: rowHeight(),
                        paddingHorizontal: 8,
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 8,
                      }}
                    >
                      <Icon name="queue" color={theme().colors.secondary} />
                      <Text
                        style={[
                          { ...captionStyleOf(theme()), color: theme().colors.secondary, flex: 1 },
                          { numberOfLines: 1 },
                        ]}
                      >
                        {row().preview}
                      </Text>
                      <If
                        when={
                          order().canMove(row().messageId, -1) ||
                          order().canMove(row().messageId, 1)
                        }
                      >
                        {moveButton(-1)}
                        {moveButton(1)}
                      </If>
                      <Button
                        emphasis="quiet"
                        accessibilityLabel={tr('Edit queued message {number}', {
                          number: number(),
                        })}
                        tooltip={renderTip(() => tr('Edit message'))}
                        disabled={!connected() || busy() !== null || editing() !== null}
                        onPress={inputAction(act, request('edit'))}
                        style={actionStyle()}
                        focusStyle={resolveFocusRingStyle(theme())}
                      >
                        <Icon name="edit" color={theme().colors.muted} />
                      </Button>
                      <Button
                        emphasis="quiet"
                        accessibilityLabel={tr('Remove queued message {number}', {
                          number: number(),
                        })}
                        tooltip={renderTip(() => tr('Remove message'))}
                        disabled={!connected() || busy() !== null || editing() !== null}
                        onPress={inputAction(act, request('retract'))}
                        style={actionStyle()}
                        focusStyle={resolveFocusRingStyle(theme())}
                      >
                        <Icon name="close" color={theme().colors.muted} />
                      </Button>
                      <Button
                        emphasis="quiet"
                        accessibilityLabel={tr('Steer queued message {number} now', {
                          number: number(),
                        })}
                        tooltip={renderTip(() => tr('Steer now · use in the current turn'))}
                        disabled={!connected() || busy() !== null || editing() !== null}
                        onPress={inputAction(act, request('promote'))}
                        style={actionStyle()}
                        focusStyle={resolveFocusRingStyle(theme())}
                      >
                        <Icon name="send" color={theme().colors.muted} />
                      </Button>
                    </View>
                  );
                }}
              </Each>
            </Scroll>
          </If>
          {feedback()}
        </If>
        <Each of={editing() ? [editing()!] : []} key={(edit) => edit.messageId}>
          {(edit) => {
            const focused = signal(false);
            effect(() => {
              if (!focused() || hasOpenModalSurface()) return;
              return keymap.bind(
                'escape',
                () => {
                  if (!composing()) cancel();
                },
                { when: 'always' },
              );
            });
            return (
              <Scroll
                onFocusIn={() => focused.set(true)}
                onFocusOut={() => focused.set(false)}
                style={{ maxHeight: height(), minHeight: 0, flexShrink: 1, flexGrow: 0 }}
              >
                <View style={{ padding: 12, gap: 8 }}>
                  <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
                    {entry(edit().messageId)
                      ? tr('Edit queued message')
                      : tr('Message no longer queued · your edit is kept')}
                    {edit().hasAttachments ? ' · attachments kept' : ''}
                  </Text>
                  <If when={edit().quotes.length > 0}>
                    <Text
                      style={{
                        ...captionStyleOf(theme()),
                        color: theme().colors.secondary,
                        marginLeft: 6,
                      }}
                    >
                      {quotePreview(edit().quotes)}
                    </Text>
                  </If>
                  <Input
                    accessibilityLabel={tr('Queued message editor')}
                    autoFocus
                    multiline
                    submitBehavior="submit"
                    value={edit().text}
                    readonly={busy() !== null}
                    onChange={({ value: text }) => editing.set({ ...edit(), text })}
                    onCompositionChange={(event) => composing.set(event.composing)}
                    onSubmit={({ text }) => {
                      if (composing()) return;
                      editing.set({ ...edit(), text });
                      void save();
                    }}
                    style={{
                      ...bodyStyleOf(theme()),
                      color: theme().colors.text,
                      minHeight: 32,
                      maxHeight: readerHeight(),
                    }}
                  />
                  <If when={review()}>
                    <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
                      {tr('Current queued message')}
                    </Text>
                    <Scroll style={{ maxHeight: readerHeight(), flexGrow: 0 }}>
                      <Text
                        style={[
                          { ...bodyStyleOf(theme()), color: theme().colors.secondary },
                          { userSelect: 'text' },
                        ]}
                      >
                        {review()!.message}
                        {review()!.quotes.length > 0 ? '\n\n' + quotePreview(review()!.quotes) : ''}
                      </Text>
                    </Scroll>
                    <View style={{ flexDirection: 'row', gap: 8 }}>
                      <Button
                        emphasis="quiet"
                        accessibilityLabel={tr('Keep my queued message edit')}
                        disabled={busy() !== null}
                        onPress={inputAction(resolveReview, false)}
                        style={resolveControlStyle(theme(), { touch: isTouchIdiom() })}
                      >
                        <Text style={{ color: theme().colors.secondary }}>
                          {tr('Keep my edit')}
                        </Text>
                      </Button>
                      <Button
                        emphasis="quiet"
                        accessibilityLabel={tr('Use current queued message')}
                        disabled={busy() !== null}
                        onPress={inputAction(resolveReview, true)}
                        style={resolveControlStyle(theme(), { touch: isTouchIdiom() })}
                      >
                        <Text style={{ color: theme().colors.secondary }}>
                          {tr('Use current message')}
                        </Text>
                      </Button>
                    </View>
                  </If>
                  <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8 }}>
                    <Button
                      emphasis="quiet"
                      accessibilityLabel={tr('Save queued message')}
                      disabled={
                        !connected() ||
                        busy() !== null ||
                        composing() ||
                        !entry(edit().messageId) ||
                        edit().revision !== revision() ||
                        !hasContent(edit())
                      }
                      onPress={inputAction(save, null)}
                      style={resolveControlStyle(theme(), { touch: isTouchIdiom() })}
                      focusStyle={resolveFocusRingStyle(theme())}
                    >
                      <Text style={{ color: theme().colors.accentText }}>{tr('Save')}</Text>
                    </Button>
                    <If when={entry(edit().messageId) && edit().revision !== revision()}>
                      <Button
                        emphasis="quiet"
                        accessibilityLabel={tr('Review current queued message')}
                        disabled={!connected() || busy() !== null}
                        onPress={inputAction(reviewLatest, null)}
                        style={resolveControlStyle(theme(), { touch: isTouchIdiom() })}
                      >
                        <Text style={{ color: theme().colors.secondary }}>
                          {tr('Review current message')}
                        </Text>
                      </Button>
                    </If>
                    <If when={!entry(edit().messageId)}>
                      <Button
                        emphasis="quiet"
                        accessibilityLabel={tr('Copy queued message edit')}
                        onPress={inputAction(copyEdit, null)}
                        style={resolveControlStyle(theme(), { touch: isTouchIdiom() })}
                      >
                        <Text style={{ color: theme().colors.secondary }}>
                          {copied() === edit().text ? tr('Edit copied') : tr('Copy edit')}
                        </Text>
                      </Button>
                    </If>
                    <Button
                      emphasis="quiet"
                      accessibilityLabel={tr('Cancel queued message edit')}
                      disabled={busy() !== null}
                      onPress={inputAction(cancel, null)}
                      style={resolveControlStyle(theme(), { touch: isTouchIdiom() })}
                    >
                      <Text style={{ color: theme().colors.muted }}>{tr('Cancel')}</Text>
                    </Button>
                  </View>
                  {feedback()}
                </View>
              </Scroll>
            );
          }}
        </Each>
      </View>
    ),
  };
}
