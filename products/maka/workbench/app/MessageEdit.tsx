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

import { UiError, errorText, message as uiMessage, renderText, type UiText } from './text';
import { tr } from './locale';
import { toast } from './toastStore';
import { cleanup, computed, effect, inputAction, keymap, signal, Text, untracked, View } from 'nsh';
import type { QuoteRef } from '../../../../packages/plugin-sdk/src/index.js';
import type { Signal } from 'nsh';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { useHost } from './host';
import {
  canRegenerateFromText,
  messageKey,
  sameHistoryRow,
  type Row,
  userAuthored,
} from './history';
import { readOriginal, type OriginalMessage } from './MessageCopy';
import type { MessageMenu } from './messageMenu';
import { hasOpenModalSurface } from './ModalDialog';
import { forkTitle, type SessionAction } from './sessionLifecycle';
import { Icon } from './Icon';
import {
  Button,
  FONT_SIZES,
  IconButton,
  resolveControlFocusStyle,
  resolveControlStyle,
  resolveDisabledStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveSurfaceStatusForeground,
  resolveThemeNominalRadius,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';

type Target = OriginalMessage & { turnId?: string };
const sameTarget = (left: Target | null, right: Target | null) =>
  left === right ||
  (left !== null &&
    right !== null &&
    left.sessionId === right.sessionId &&
    left.key === right.key &&
    left.turnId === right.turnId &&
    sameHistoryRow(left.position, right.position));

export type InlineEdit =
  | { text: null; notice: UiText }
  | { text: string; original: string; notice: UiText };

type EditProps = {
  row(): Row | null;
  ownerKey?(): string;
  sessionId: string;
  through(): number;
};

function editTarget(props: EditProps) {
  return computed<Target | null>(
    () => {
      const row = props.row();
      if (!row || row.role !== 'user' || row.field !== 'body' || !row.position) return null;
      // A message the Host generated is not the user's to edit and resend as their own.
      if (!userAuthored(row)) return null;
      return {
        sessionId: props.sessionId,
        key: props.ownerKey?.() ?? messageKey(row),
        role: 'user',
        position: { ...row.position },
        through: row.metadataThrough ?? props.through(),
        turnId: row.turnId,
      };
    },
    { equals: sameTarget },
  );
}

type ActionProps = EditProps & {
  menu?: MessageMenu;
  menuOnly?: boolean;
};

export function MessageEdit(
  props: ActionProps & { inline: Signal<InlineEdit | null>; archived(): boolean },
) {
  const originalTarget = editTarget(props);
  const target = () =>
    props.archived() || props.row()?.totalBytes === 0 ? null : originalTarget();
  const edit = (original: Target | null) => {
    if (original && sameTarget(target(), original) && !props.inline())
      props.inline.set({ text: null, notice: '' });
  };
  props.menu?.add({
    kind: 'edit',
    label: () => tr('Edit message'),
    busy: () => props.inline() !== null,
    action: () => (target() === null ? null : inputAction(edit, target())),
  });
  return (
    <If when={!props.menuOnly && target() !== null}>
      <IconButton
        size="sm"
        label={tr('Edit message')}
        icon="edit"
        onPress={inputAction(edit, target())}
      />
    </If>
  );
}

export function RegenerateInFork(
  props: ActionProps & {
    regenerate(action: Extract<SessionAction, { kind: 'fork' }>, text: string): Promise<boolean>;
  },
) {
  const host = useHost();
  const pending = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const originalTarget = editTarget(props);
  const target = () => {
    const row = props.row();
    return row && canRegenerateFromText(row) ? originalTarget() : null;
  };
  const owns = (original: Target) => alive && sameTarget(target(), original);
  const regenerate = async (original: Target | null) => {
    if (!original || !owns(original) || pending()) return;
    pending.set(true);
    try {
      const text = await readOriginal(host, original, () => owns(original));
      if (text === null) return;
      if (!text.trim()) throw new UiError('This message has no text to edit.');
      const observed = await host.query('agent', 'observe', { sessionId: original.sessionId });
      if (!owns(original)) return;
      if (observed.session.id !== original.sessionId)
        throw new UiError('The Host observed a different conversation.');
      const opened = await props.regenerate(
        {
          kind: 'fork',
          session: observed.session,
          title: forkTitle(observed.session.title),
          position: { kind: 'before_source_turn', position: original.position },
        },
        text,
      );
      if (opened === false && owns(original)) {
        toast.show({
          id: 'message.regenerate',
          tone: 'info',
          message: renderText(uiMessage('Fork created. Open it in Sessions.')),
        });
      }
    } catch (reason) {
      if (owns(original)) {
        toast.show({
          id: 'message.regenerate',
          tone: 'danger',
          message: renderText(errorText(reason, 'Could not fork the conversation.')),
        });
      }
    } finally {
      if (alive) pending.set(false);
    }
  };
  props.menu?.add({
    kind: 'regenerate',
    label: () => tr('Regenerate in a fork'),
    busy: pending,
    action: () => (target() === null ? null : inputAction(regenerate, target())),
  });
  return (
    <If when={!props.menuOnly && target() !== null}>
      <IconButton
        size="sm"
        label={tr('Regenerate in a fork')}
        tooltip={pending() ? tr('Creating fork…') : undefined}
        icon="refresh"
        disabled={pending()}
        onPress={inputAction(regenerate, target())}
      />
    </If>
  );
}

export function MessageEditor(
  props: EditProps & {
    state: Signal<InlineEdit | null>;
    correct(text: string, quote: QuoteRef): UiText | null;
  },
) {
  const host = useHost();
  const composing = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const target = editTarget(props);
  const edit = () => props.state();
  // The original is read by the editor shown, so an edit that scrolled away
  // before it loaded reads it again when it returns.
  let loading: InlineEdit | null = null;
  const load = async (current: InlineEdit, original: Target) => {
    try {
      const text = await readOriginal(
        host,
        original,
        () => alive && sameTarget(target(), original),
      );
      if (text === null || props.state() !== current) return;
      if (!text.trim()) throw new UiError('This message has no text to edit.');
      props.state.set({ ...current, text, original: text });
    } catch (reason) {
      if (props.state() === current)
        props.state.set({
          ...current,
          notice: errorText(reason, 'Could not load conversation history.'),
        });
    }
  };
  effect(() => {
    const current = edit();
    const original = target();
    if (!current || current.text !== null || current.notice || !original || loading === current)
      return;
    loading = current;
    untracked(() => void load(current, original));
  });
  const sendable = () => {
    const current = edit();
    return (
      current !== null &&
      current.text !== null &&
      current.text.trim() !== '' &&
      current.text.trim() !== current.original.trim() &&
      !composing() &&
      target() !== null
    );
  };
  const cancel = () => props.state.set(null);
  const send = (original: Target | null) => {
    const current = edit();
    const row = props.row();
    if (
      !alive ||
      !row ||
      !original ||
      !sendable() ||
      !sameTarget(target(), original) ||
      current?.text == null
    )
      return;
    const excerpt = current.original.trim().match(/^.{1,160}/su)?.[0];
    if (!excerpt) return;
    const failure = props.correct(current.text, {
      text: excerpt,
      label: tr('Correction to my earlier message'),
      sourceMessageId: row.messageId,
      sourceTurnId: row.turnId,
    });
    if (failure === null) props.state.set(null);
    else props.state.set({ ...current, notice: failure });
  };
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const bodyStyle = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 22,
  });
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const btnControlStyle = () => resolveControlStyle(theme(), { touch: shared.isTouchIdiom() });
  const accentActionFg = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const hoverBg = resolveOpaqueLayer(t.surfaces.panel.states.hover, bg);
    const pressBg = resolveOpaqueLayer(t.surfaces.panel.states.press, bg);
    return resolveReadableToneAcross(t.colors.accentText, [bg, hoverBg, pressBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const cancelActionFg = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const hoverBg = resolveOpaqueLayer(t.surfaces.panel.states.hover, bg);
    const pressBg = resolveOpaqueLayer(t.surfaces.panel.states.press, bg);
    return resolveReadableToneAcross(t.colors.secondary, [bg, hoverBg, pressBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const dangerFg = () => resolveSurfaceStatusForeground(theme(), 'panel', 'danger');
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
    <If when={edit()}>
      {(current) => (
        <View
          onFocusIn={() => focused.set(true)}
          onFocusOut={() => focused.set(false)}
          style={{ alignSelf: 'flex-end', width: '78%', minWidth: 0, gap: 8 }}
        >
          <View
            style={{
              paddingHorizontal: 16,
              paddingVertical: 12,
              borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 20),
              backgroundColor: theme().surfaces.sheet.background,
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.accent,
            }}
          >
            <If
              when={current().text !== null}
              else={
                <Text style={{ ...bodyStyle(), color: theme().colors.muted }}>
                  {current().notice !== '' ? '' : tr('Loading…')}
                </Text>
              }
            >
              <Input
                accessibilityLabel={tr('Message editor')}
                autoFocus
                multiline
                submitBehavior="submit"
                value={current().text ?? ''}
                onChange={({ value: text }) => {
                  const latest = edit();
                  if (latest?.text != null) props.state.set({ ...latest, text, notice: '' });
                }}
                onCompositionChange={(event) => composing.set(event.composing)}
                onSubmit={({ text }) => {
                  if (composing()) return;
                  const latest = edit();
                  if (latest?.text == null) return;
                  props.state.set({ ...latest, text });
                  send(target());
                }}
                style={{ ...bodyStyle(), color: theme().colors.text, minHeight: 24 }}
              />
            </If>
          </View>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'flex-end',
              gap: 8,
            }}
          >
            <Text
              style={[
                {
                  ...captionStyle(),
                  color: current().notice !== '' ? dangerFg() : theme().colors.muted,
                  flexShrink: 1,
                },
                { userSelect: 'text' },
              ]}
            >
              {current().notice !== ''
                ? renderText(current().notice)
                : props.row()?.attachments?.length || props.row()?.hasReferences
                  ? tr(
                      'Only the text is corrected. Attachments and references stay on the original.',
                    )
                  : tr('Sends a correction here. The original stays in the conversation.')}
            </Text>
            <Button
              emphasis="quiet"
              accessibilityLabel={tr('Cancel')}
              onPress={inputAction(cancel, null)}
              style={btnControlStyle()}
              focusStyle={resolveControlFocusStyle(theme())}
              disabledStyle={resolveDisabledStyle(theme())}
            >
              <Text style={{ ...captionStyle(), color: cancelActionFg() }}>{tr('Cancel')}</Text>
            </Button>
            <Button
              emphasis="quiet"
              accessibilityLabel={tr('Send correction')}
              disabled={!sendable()}
              onPress={inputAction(send, target())}
              style={{ ...btnControlStyle(), flexDirection: 'row', alignItems: 'center', gap: 4 }}
              focusStyle={resolveControlFocusStyle(theme())}
              disabledStyle={resolveDisabledStyle(theme())}
            >
              <Icon name="send" color={accentActionFg()} />
              <Text style={{ ...captionStyle(), color: accentActionFg() }}>
                {tr('Send correction')}
              </Text>
            </Button>
          </View>
        </View>
      )}
    </If>
  );
}

export function TurnRetry(props: {
  /** The user message that opened the failed turn. */
  row(): Row | null;
  sessionId: string;
  through(): number;
  /** Why the text cannot be sent now, or null. */
  blocked(): string | null;
  send(text: string): Promise<void>;
}) {
  const host = useHost();
  const pending = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const target = computed<Target | null>(
    () => {
      const row = props.row();
      if (!row || row.role !== 'user' || row.field !== 'body' || !row.position) return null;
      // Text replay must not drop attachments or structured references.
      if (!canRegenerateFromText(row)) return null;
      return {
        sessionId: props.sessionId,
        key: messageKey(row),
        role: 'user',
        position: { ...row.position },
        through: row.metadataThrough ?? props.through(),
        turnId: row.turnId,
      };
    },
    { equals: sameTarget },
  );
  const owns = (original: Target) => alive && sameTarget(target(), original);
  const retry = async (original: Target | null) => {
    if (!original || !owns(original) || pending()) return;
    const initialBlocked = props.blocked();
    if (initialBlocked) {
      toast.show({ id: 'message.retry', tone: 'warning', message: renderText(initialBlocked) });
      return;
    }
    pending.set(true);
    try {
      const text = await readOriginal(host, original, () => owns(original));
      if (text === null) return;
      if (!text.trim()) throw new UiError('This message has no text to edit.');
      // The draft may have changed while the text was read.
      const blocked = props.blocked();
      if (blocked) {
        toast.show({ id: 'message.retry', tone: 'warning', message: renderText(blocked) });
        return;
      }
      await props.send(text);
    } catch (reason) {
      if (owns(original)) {
        toast.show({
          id: 'message.retry',
          tone: 'danger',
          message: renderText(errorText(reason, 'Could not send the message.')),
        });
      }
    } finally {
      if (alive) pending.set(false);
    }
  };
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const btnControlStyle = () => resolveControlStyle(theme(), { touch: shared.isTouchIdiom() });
  const accentActionFg = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const hoverBg = resolveOpaqueLayer(t.surfaces.panel.states.hover, bg);
    const pressBg = resolveOpaqueLayer(t.surfaces.panel.states.press, bg);
    return resolveReadableToneAcross(t.colors.accentText, [bg, hoverBg, pressBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  return (
    <If when={target() !== null}>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          minWidth: 0,
          // The glyph starts where the failure above it does.
          marginLeft: -btnControlStyle().paddingHorizontal,
        }}
      >
        <Button
          emphasis="quiet"
          accessibilityLabel={tr('Retry')}
          disabled={pending()}
          onPress={inputAction(retry, target())}
          style={{ ...btnControlStyle(), flexDirection: 'row', alignItems: 'center', gap: 4 }}
          focusStyle={resolveControlFocusStyle(theme())}
          disabledStyle={resolveDisabledStyle(theme())}
        >
          <Icon name="refresh" color={accentActionFg()} />
          <Text
            style={{
              fontSize: FONT_SIZES.secondary,
              lineHeight: theme().terminal ? 16 : 20,
              color: accentActionFg(),
            }}
          >
            {tr('Retry')}
          </Text>
        </Button>
      </View>
    </If>
  );
}
