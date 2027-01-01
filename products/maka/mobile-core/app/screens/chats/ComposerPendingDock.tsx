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

import { trimHostWhitespace } from '../../hostText';
import {
  computed,
  createMotion,
  keyboardFrame,
  LayoutAnimation,
  platform,
  reduceMotion,
  Scroll,
  signal,
  Text,
  token,
  View,
  type JSX,
  type ViewStyle,
} from 'nsh';
import {
  ContextMenu,
  createNavStack,
  Dialog,
  Input,
  NavPage,
  NavStack,
  MenuButton,
  type MenuButtonItem,
} from 'nsh/base';
import { tr } from '../../locale';
import { canRetryPendingSend, type createConversationController } from '../../state/chat';
import { pendingSendBubble } from '../../state/steerQueue';
import { roomText } from '../../state/roomDraft';
import { createTextCopy } from '../../copyText';
import { hapticSelection } from '../../state/preferences';
import { motion, spacing, type } from '../../theme/tokens';
import { ActionButton, Button, Icon } from '../../ui';
import { confirmDiscard, SheetHeader } from '../../ui/SheetHeader';
import { type OnAttachmentPreview, UploadedAttachments } from './AttachmentStrip';
import { sendMotionKey, sendTransition } from './sendMotion';

type Controller = ReturnType<typeof createConversationController>;
type QueuedMessage = NonNullable<Awaited<ReturnType<Controller['readQueuedMessage']>>>;
export type QueueEdit = {
  messageId: string;
  base: QueuedMessage;
  text: string;
  latest?: QueuedMessage;
};

export const pendingDockLimits = { delivery: 152, compactDelivery: 56, queue: 220 } as const;

const queueActionStyle = {
  width: spacing.rowMinHeight,
  height: spacing.rowMinHeight,
  borderRadius: spacing.controlRadius,
  alignItems: 'center',
  justifyContent: 'center',
} as const;
const preview = { ...type.footnote, numberOfLines: 1, textOverflow: 'ellipsis' } as const;
const dockSurface = () => ({
  backgroundColor: token('surface-elevated'),
  borderColor: token('glass-border'),
  borderWidth: spacing.hairline,
  borderRadius: 18,
  borderCurve: 'continuous' as const,
});

function DockAction(props: { label: string; onPress: () => void; disabled?: boolean }) {
  return (
    <Button
      accessibilityLabel={props.label}
      disabled={props.disabled}
      onPress={props.onPress}
      class="disabled:opacity-40"
      activeStyle={{ backgroundColor: token('glass-action-bg') }}
      style={{
        minHeight: 44,
        minWidth: 44,
        borderRadius: spacing.controlRadius,
        paddingHorizontal: 8,
        justifyContent: 'center',
        alignItems: 'center',
      }}
    >
      <Text style={{ ...type.subheadlineMedium, color: token('glass-accent') }}>{props.label}</Text>
    </Button>
  );
}

function PendingBubble(props: {
  text: string;
  accessibilityLabel: string;
  items: MenuButtonItem[];
  onSelect: (event: { id: string }) => void;
  compact: boolean;
  problem?: boolean;
  uncertain?: boolean;
  motionKey?: string;
  children?: JSX.Element;
}) {
  const entrance = reduceMotion()
    ? undefined
    : createMotion({ enter: 'fadeInUp', duration: motion.normal });
  return (
    <View
      style={{
        ...entrance?.style,
        flexDirection: 'row',
        justifyContent: 'flex-end',
        alignItems: 'center',
      }}
    >
      <If when={props.problem}>
        <MenuButton
          accessibilityLabel={props.accessibilityLabel}
          items={props.items}
          onSelect={props.onSelect}
          style={{ width: 44, height: 44, alignItems: 'center', justifyContent: 'center' }}
        >
          <View
            style={{
              width: 20,
              height: 20,
              borderRadius: 10,
              backgroundColor: token(props.uncertain ? 'glass-muted' : 'glass-destructive'),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Text style={{ fontSize: 14, fontWeight: '600', color: token('primary-foreground') }}>
              !
            </Text>
          </View>
        </MenuButton>
      </If>
      <View style={{ flexShrink: 1, maxWidth: '84%' }}>
        <ContextMenu
          items={props.items}
          onSelect={props.onSelect}
          trigger={
            <View
              accessibilityLabel={props.accessibilityLabel}
              sharedBounds={props.motionKey}
              sharedTransition={sendTransition}
              style={{
                backgroundColor: token('user-bubble-tint'),
                gap: 4,
                borderRadius: 18,
                borderCurve: 'continuous',
                paddingHorizontal: 14,
                paddingVertical: 10,
              }}
            >
              <If when={props.text}>
                <Text
                  style={{
                    ...type.body,
                    color: token('foreground'),
                    numberOfLines: props.compact ? 1 : undefined,
                    textOverflow: 'ellipsis',
                  }}
                >
                  {props.text}
                </Text>
              </If>
              {props.children}
            </View>
          }
        />
      </View>
    </View>
  );
}

function DockRegion(props: {
  inSheet: boolean;
  inlineLimit: number;
  contentStyle: ViewStyle;
  children: JSX.Element;
}) {
  return (
    <If
      when={props.inSheet}
      else={
        <Scroll
          style={{ maxHeight: props.inlineLimit, flexShrink: 1 }}
          contentStyle={props.contentStyle}
          keyboardShouldPersistTaps="handled"
        >
          {props.children}
        </Scroll>
      }
    >
      <View style={props.contentStyle}>{props.children}</View>
    </If>
  );
}

export function ComposerPendingDock(props: {
  ctrl: Controller;
  rootId: string;
  sessionId: string;
  editor: ReturnType<typeof signal<QueueEdit | null>>;
  inSheet: boolean;
  showQueue: boolean;
  compactDelivery: boolean;
  onOpenPending(): void;
  onEdit(messageId: string): void;
  expanded: boolean;
  onExpandedChange: (expanded: boolean) => void;
  generation?: number;
  dictating: boolean;
  onPreview: OnAttachmentPreview;
  focusComposer: () => void;
}) {
  const ctrl = props.ctrl;
  const editing = props.editor;
  const deliveryCount = () => ctrl.pendingSends().length + ctrl.steeringMessages().length;
  const foldedDelivery = () =>
    !props.inSheet &&
    (deliveryCount() > 1 ||
      (props.compactDelivery && !!ctrl.pendingSends()[0]?.draft.attachments.length));
  const hiddenProblem = computed(() =>
    ctrl
      .pendingSends()
      .some(
        (send, i, sends) =>
          i < sends.length - 1 && (send.state === 'failed' || send.state === 'unknown'),
      ),
  );
  const visibleSends = () =>
    foldedDelivery() ? ctrl.pendingSends().slice(-1) : ctrl.pendingSends();
  const visibleSteers = () =>
    !foldedDelivery()
      ? ctrl.steeringMessages()
      : ctrl.pendingSends().length
        ? []
        : ctrl.steeringMessages().slice(-1);
  const rowPresent = ctrl.editableMessage;
  const steerItems = (key: string | undefined, text: string): MenuButtonItem[] => {
    const disabled = ctrl.queueBusy() || !!editing();
    const items: MenuButtonItem[] = [
      { id: 'detail', label: tr('Steer · Waiting for next step'), disabled: true },
      {
        id: key ? `copy:${key}` : 'copy:unavailable',
        label: tr('Copy'),
        icon: 'doc.on.doc',
        disabled: !key || !text || disabled,
      },
    ];
    if (key)
      items.push(
        {
          id: `edit:${key}`,
          label: tr('Edit'),
          icon: 'pencil',
          disabled: disabled || props.dictating,
        },
        { id: `delete:${key}`, label: tr('Delete'), icon: 'trash', destructive: true, disabled },
      );
    return items;
  };
  const selectSteer = (id: string, messageId: string) => {
    const key = ctrl.queuedSteers().get(messageId)?.menuKey;
    if (!key || ctrl.queueBusy() || editing()) return;
    if (id === `copy:${key}`)
      void ctrl.copyQueuedSteer(messageId, key, (message) => void copy(message, tr('Copied')));
    else if (id === `edit:${key}`) props.onEdit(messageId);
    else if (id === `delete:${key}`) void ctrl.cancelQueuedMessage(messageId);
  };
  const copy = createTextCopy();
  const toggle = () => {
    hapticSelection();
    if (!reduceMotion())
      LayoutAnimation.configureNext(LayoutAnimation.create(motion.normal, 'easeInEaseOut'));
    props.onExpandedChange(!props.expanded);
  };

  return (
    <If when={deliveryCount() || props.showQueue}>
      <View
        testID="composer-pending-dock"
        style={{ paddingBottom: 6, gap: 6, pointerEvents: 'box-none' }}
      >
        <If when={deliveryCount()}>
          <View style={{ flexDirection: 'row', alignItems: 'center' }}>
            <If when={foldedDelivery()}>
              <Button
                onPress={props.onOpenPending}
                accessibilityLabel={tr('Pending') + ' · ' + deliveryCount()}
                style={{
                  minWidth: 44,
                  minHeight: 44,
                  alignItems: 'center',
                  justifyContent: 'center',
                  flexDirection: 'row',
                  gap: 4,
                }}
              >
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 4,
                    backgroundColor: token('surface-muted'),
                    borderRadius: 16,
                    paddingVertical: 6,
                    paddingHorizontal: 10,
                  }}
                >
                  <Icon
                    name={hiddenProblem() ? 'warning' : 'chevronDown'}
                    size={15}
                    color={token(hiddenProblem() ? 'destructive' : 'foreground')}
                  />
                  <Text style={{ ...type.footnote, color: token('foreground') }}>
                    {deliveryCount()}
                  </Text>
                </View>
              </Button>
            </If>
            <View style={{ flex: 1, minWidth: 0 }}>
              <DockRegion
                inSheet={props.inSheet}
                inlineLimit={
                  props.compactDelivery
                    ? pendingDockLimits.compactDelivery
                    : pendingDockLimits.delivery
                }
                contentStyle={{ gap: 5 }}
              >
                <Each of={visibleSends()} key={(send) => send.id}>
                  {(send) => {
                    const bubble = computed(() => pendingSendBubble(send(), ctrl.queuedSteers()));
                    const text = computed(() => {
                      const { preview } = bubble();
                      return ctrl.isRoom() ? roomText(preview) : preview;
                    });
                    const failed = () => send().state === 'failed';
                    const uncertain = () => send().state === 'unknown';
                    const motionKey = () => {
                      const messageId = send().messageId;
                      return messageId
                        ? sendMotionKey(props.rootId, props.sessionId, messageId)
                        : undefined;
                    };
                    const detail = () => {
                      const current = send();
                      return current.state === 'failed' || current.state === 'unknown'
                        ? current.detail
                        : current.state === 'sending' || current.state === 'started'
                          ? tr('Sending…')
                          : current.delivery === 'queue'
                            ? tr('Waiting for queue…')
                            : tr('Steer · Waiting for next step');
                    };
                    const items = (): MenuButtonItem[] => {
                      const current = send();
                      if (current.state === 'queued' && current.delivery === 'steer')
                        return steerItems(bubble().menuKey, text());
                      const copyItem = {
                        id: 'copy',
                        label: tr('Copy'),
                        icon: 'doc.on.doc',
                        disabled: !text(),
                      };
                      if (!failed() && !uncertain())
                        return [{ id: 'detail', label: detail(), disabled: true }, copyItem];
                      const offline = props.generation === undefined;
                      const busy = ctrl.sending() || props.dictating;
                      const menu: MenuButtonItem[] = [
                        { id: 'detail', label: detail(), disabled: true },
                        {
                          id: 'edit',
                          label: tr('Edit in composer'),
                          icon: 'pencil',
                          disabled: busy,
                        },
                      ];
                      if (uncertain())
                        menu.push({
                          id: 'check',
                          label: tr('Check status'),
                          icon: 'arrow.clockwise',
                          disabled: offline || ctrl.checkingSend() !== null,
                        });
                      if (canRetryPendingSend(send()))
                        menu.push({
                          id: 'retry',
                          label: tr('Retry'),
                          icon: 'arrow.clockwise',
                          disabled: offline || busy,
                        });
                      return [
                        ...menu,
                        copyItem,
                        { id: 'dismiss', label: tr('Dismiss'), icon: 'xmark' },
                      ];
                    };
                    const select = ({ id }: { id: string }) => {
                      const current = send();
                      if (current.state === 'queued' && current.delivery === 'steer')
                        selectSteer(id, current.messageId);
                      else if (id === 'copy') void copy(text(), tr('Copied'));
                      else if (id === 'edit' && !props.dictating && ctrl.editPendingSend(send().id))
                        props.focusComposer();
                      else if (id === 'retry' && !props.dictating)
                        void ctrl.retryPendingSend(send().id);
                      else if (id === 'check') void ctrl.checkPendingSend(send().id);
                      else if (id === 'dismiss') ctrl.dismissPendingSend(send().id);
                    };
                    return (
                      <PendingBubble
                        compact={props.compactDelivery}
                        text={
                          props.compactDelivery
                            ? [text(), send().draft.attachments[0]?.name]
                                .filter(Boolean)
                                .join(' · ')
                            : text()
                        }
                        accessibilityLabel={[
                          text(),
                          ...send().draft.attachments.map((item) => item.name),
                          detail(),
                        ]
                          .filter(Boolean)
                          .join(' · ')}
                        items={items()}
                        onSelect={select}
                        problem={failed() || uncertain()}
                        uncertain={uncertain()}
                        motionKey={motionKey()}
                      >
                        <If when={!props.compactDelivery}>
                          <UploadedAttachments
                            sheet={props.inSheet}
                            items={send().draft.attachments}
                            onPreview={props.onPreview}
                          />
                        </If>
                      </PendingBubble>
                    );
                  }}
                </Each>
                <Each of={visibleSteers()} key={(entry) => entry.messageId}>
                  {(entry) => (
                    <PendingBubble
                      compact={props.compactDelivery}
                      text={entry().preview}
                      accessibilityLabel={
                        entry().preview + ' · ' + tr('Steer · Waiting for next step')
                      }
                      items={steerItems(
                        ctrl.queuedSteers().get(entry().messageId)?.menuKey,
                        entry().preview,
                      )}
                      onSelect={({ id }) => {
                        selectSteer(id, entry().messageId);
                      }}
                    />
                  )}
                </Each>
              </DockRegion>
            </View>
          </View>
        </If>

        <If when={props.showQueue}>
          <View
            style={{
              ...dockSurface(),
              maxHeight: props.inSheet ? undefined : pendingDockLimits.queue,
              overflow: 'hidden',
            }}
          >
            <View
              role="button"
              accessibilityLabel={tr('Queued Messages ({count})', {
                count: ctrl.queuedMessages().length,
              })}
              accessibilityState={{ expanded: props.expanded }}
              onPress={toggle}
              activeStyle={{ backgroundColor: token('glass-action-bg') }}
              style={{
                minHeight: 44,
                paddingHorizontal: 12,
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
                flexShrink: 0,
              }}
            >
              <Icon name="queue" color={token('glass-muted')} size={16} />
              <Text style={{ ...type.caption, color: token('glass-foreground') }}>
                {tr('{count} queued', { count: ctrl.queuedMessages().length })}
              </Text>
              <Text style={{ ...preview, flex: 1, color: token('glass-muted') }}>
                {props.expanded ? '' : ctrl.queuedMessages()[0]?.preview}
              </Text>
              <View style={{ transform: [{ rotate: props.expanded ? '180deg' : '0deg' }] }}>
                <Icon name="chevronDown" color={token('glass-muted')} size={14} />
              </View>
            </View>

            <If when={props.expanded}>
              <DockRegion
                inSheet={props.inSheet}
                inlineLimit={175}
                contentStyle={{ paddingHorizontal: 12, paddingBottom: 6 }}
              >
                <If when={ctrl.queueError()}>
                  {(detail) => (
                    <Text
                      style={{
                        ...type.footnote,
                        color: token('glass-destructive'),
                        marginBottom: 4,
                      }}
                    >
                      {detail()}
                    </Text>
                  )}
                </If>
                <Each of={ctrl.queuedMessages()} key={(entry) => entry.messageId}>
                  {(entry) => {
                    const messageId = entry().messageId;
                    const label = () => entry().preview || tr('Queued turn');
                    const disabled = () => props.generation === undefined || ctrl.queueBusy();
                    const menuKey = () =>
                      JSON.stringify([
                        props.rootId,
                        props.sessionId,
                        props.generation,
                        ctrl.queue()?.revision,
                        messageId,
                      ]);
                    const items = (): MenuButtonItem[] => {
                      const key = menuKey();
                      const options: MenuButtonItem[] = [];
                      if (ctrl.canMoveQueuedMessage(messageId, -1))
                        options.push({
                          id: 'up:' + key,
                          label: tr('Move up'),
                          icon: 'arrow.up',
                        });
                      if (ctrl.canMoveQueuedMessage(messageId, 1))
                        options.push({
                          id: 'down:' + key,
                          label: tr('Move down'),
                          icon: 'arrow.down',
                        });
                      const remove: MenuButtonItem = {
                        id: 'remove:' + key,
                        label: tr('Remove queued message'),
                        icon: 'trash',
                        destructive: true,
                      };
                      if (!options.length) return [remove];
                      options.push({
                        id: 'remove-section',
                        label: '',
                        inline: true,
                        items: [remove],
                      });
                      return options;
                    };
                    const select = ({ id }: { id: string }) => {
                      const revision = ctrl.queue()?.revision;
                      if (
                        disabled() ||
                        editing() ||
                        revision === undefined ||
                        !rowPresent(messageId)
                      )
                        return;
                      const key = menuKey();
                      if (id === 'remove:' + key) void ctrl.cancelQueuedMessage(messageId);
                      else if (id === 'up:' + key || id === 'down:' + key)
                        ctrl.moveQueuedMessage({
                          messageId,
                          direction: id === 'up:' + key ? -1 : 1,
                          revision,
                        });
                    };
                    return (
                      <View
                        style={{
                          flexDirection: 'row',
                          alignItems: 'center',
                          borderTopWidth: spacing.hairline,
                          borderColor: token('glass-border'),
                        }}
                      >
                        <Button
                          accessibilityLabel={tr('Edit queued message') + ' · ' + label()}
                          disabled={disabled() || props.dictating}
                          disabledStyle={{ opacity: disabled() ? 0.45 : 1 }}
                          onPress={() => props.onEdit(messageId)}
                          activeStyle={{ backgroundColor: token('glass-action-bg') }}
                          style={{
                            flex: 1,
                            minWidth: 0,
                            minHeight: spacing.rowMinHeight,
                            paddingVertical: 4,
                            paddingHorizontal: 6,
                            marginLeft: -6,
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 8,
                            borderRadius: spacing.controlRadius,
                          }}
                        >
                          <Text
                            style={{
                              ...type.footnote,
                              numberOfLines: 2,
                              textOverflow: 'ellipsis',
                              flex: 1,
                              color: token('glass-foreground'),
                            }}
                          >
                            {label()}
                          </Text>
                          <View style={{ opacity: props.dictating && !disabled() ? 0.45 : 1 }}>
                            <Icon name="compose" size={16} color={token('glass-muted')} />
                          </View>
                        </Button>
                        <Button
                          accessibilityLabel={tr('Steer now') + ' · ' + label()}
                          disabled={disabled()}
                          onPress={() => void ctrl.promoteQueuedMessage(messageId)}
                          style={queueActionStyle}
                          activeStyle={{ backgroundColor: token('glass-action-bg') }}
                        >
                          <Icon name="send" size={18} color={token('glass-accent')} />
                        </Button>
                        <MenuButton
                          title={label()}
                          accessibilityLabel={tr('More') + ' · ' + label()}
                          disabled={disabled()}
                          items={items()}
                          onSelect={select}
                          style={queueActionStyle}
                          class="disabled:opacity-45"
                        >
                          <Icon name="more" size={18} color={token('glass-muted')} />
                        </MenuButton>
                      </View>
                    );
                  }}
                </Each>
                <If when={!ctrl.queuedMessages().length && ctrl.queueError()}>
                  <DockAction label={tr('Dismiss')} onPress={ctrl.clearQueueError} />
                </If>
              </DockRegion>
            </If>
          </View>
        </If>
      </View>
    </If>
  );
}

export function PendingSheet(props: {
  ctrl: Controller;
  generation?: number;
  editor: ReturnType<typeof signal<QueueEdit | null>>;
  onClose(): void;
  children: JSX.Element;
}) {
  const ctrl = props.ctrl;
  const editing = props.editor;
  const nav = createNavStack(['pending']);
  const composing = signal(false);
  const copy = createTextCopy();
  const messageId = computed(() => editing()?.messageId);
  const present = computed(() => {
    const id = messageId();
    return id !== undefined && ctrl.editableMessage(id);
  });
  const title = () => (messageId() !== undefined ? tr('Edit queued message') : tr('Pending'));
  const sameVersion = (message: QueuedMessage) =>
    message.generation === props.generation && message.revision === ctrl.queue()?.revision;
  const stale = (edit: QueueEdit) => !sameVersion(edit.base) || !present();
  const latest = (edit: QueueEdit) =>
    edit.latest && sameVersion(edit.latest) && present() ? edit.latest : undefined;
  const notice = (edit: QueueEdit) =>
    ctrl.queueError() ??
    (props.generation !== undefined && ctrl.queue() && !present()
      ? tr('This message is no longer queued.')
      : stale(edit)
        ? tr('The queue changed. Your edit is kept.')
        : null);
  const busy = () => messageId() !== undefined && ctrl.queueBusy();
  const dirty = () => {
    const edit = editing();
    return !!edit && (composing() || edit.text !== edit.base.message);
  };
  const dismissible = () => !busy() && !dirty();
  let confirming = false;
  const cancel = async () => {
    if (busy() || confirming) return;
    const edit = editing();
    if (!edit || !dirty()) return props.onClose();
    confirming = true;
    try {
      if ((await confirmDiscard()) && editing()?.base === edit.base) props.onClose();
    } finally {
      confirming = false;
    }
  };
  const reviewLatest = async () => {
    const edit = editing();
    if (!edit || busy() || composing() || props.generation === undefined || !present()) return;
    const result = await ctrl.readQueuedMessage(edit.messageId);
    if (result)
      editing.update((current) =>
        current?.base === edit.base ? { ...current, latest: result } : current,
      );
  };
  const acceptLatest = () => {
    const edit = editing();
    if (!edit || busy() || composing()) return;
    const current = latest(edit);
    if (!current) return;
    editing.set({ ...edit, base: current, latest: undefined });
    ctrl.clearQueueError();
  };
  const canSave = (edit: QueueEdit) =>
    !busy() &&
    !composing() &&
    !stale(edit) &&
    edit.text !== edit.base.message &&
    !!(trimHostWhitespace(edit.text) || edit.base.hasAttachments || edit.base.quotes.length);
  const save = async () => {
    const edit = editing();
    if (!edit || !canSave(edit)) return;
    if (!(await ctrl.updateQueuedMessage(edit.messageId, edit.base.revision, edit.text))) return;
    const current = editing();
    if (current?.base === edit.base && current.text === edit.text && !composing()) props.onClose();
  };
  const saveDisabled = computed(() => {
    const edit = editing();
    return !edit || !canSave(edit);
  });
  const ios = platform.os === 'ios';
  return (
    <Dialog
      open
      presentation="pageSheet"
      detents={['large']}
      grabber
      animation={reduceMotion() ? 'none' : 'slide'}
      accessibilityLabel={title()}
      closeOnSwipe={dismissible()}
      closeOnBackdropPress={dismissible()}
      closeOnEscape={dismissible()}
      onCancel={() => {
        if (!dismissible()) void cancel();
      }}
      onOpenChange={({ open }) => {
        if (!open) props.onClose();
      }}
      style={{ flex: 1 }}
    >
      <NavStack state={nav} style={{ flex: 1 }}>
        {() => (
          <NavPage
            title={title()}
            headerVisible={ios}
            ios={{
              headerLeftItems:
                messageId() !== undefined
                  ? [
                      {
                        key: 'cancel',
                        systemItem: 'cancel',
                        label: tr('Cancel'),
                        disabled: busy(),
                        onPress: () => void cancel(),
                      },
                    ]
                  : [],
              headerRightItems:
                messageId() !== undefined
                  ? [
                      {
                        key: 'save',
                        systemItem: 'save',
                        label: tr('Save'),
                        disabled: saveDisabled(),
                        onPress: () => void save(),
                      },
                    ]
                  : [
                      {
                        key: 'done',
                        systemItem: 'done',
                        label: tr('Done'),
                        onPress: () => void cancel(),
                      },
                    ],
            }}
            style={{
              flex: 1,
              backgroundColor: token('canvas'),
              paddingBottom: 'env(keyboard-inset-height)',
            }}
          >
            <If when={!ios}>
              <View style={{ paddingTop: 'env(safe-area-inset-top)' }}>
                <If
                  when={messageId() !== undefined}
                  else={
                    <SheetHeader
                      title={title()}
                      action={tr('Done')}
                      onPress={() => void cancel()}
                    />
                  }
                >
                  <View
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      paddingHorizontal: spacing.pageX,
                      paddingVertical: 6,
                      gap: 8,
                    }}
                  >
                    <ActionButton
                      variant="quiet"
                      compact
                      title={tr('Cancel')}
                      disabled={busy()}
                      onPress={() => void cancel()}
                    />
                    <Text
                      role="header"
                      style={{
                        ...type.headline,
                        flex: 1,
                        minWidth: 0,
                        textAlign: 'center',
                        color: token('foreground'),
                      }}
                    >
                      {title()}
                    </Text>
                    <ActionButton
                      compact
                      title={tr('Save')}
                      disabled={saveDisabled()}
                      onPress={() => void save()}
                    />
                  </View>
                </If>
              </View>
            </If>
            <If
              when={editing()}
              else={
                <Scroll
                  testID="chat-pending-sheet-scroll"
                  style={{ flex: 1 }}
                  contentStyle={{
                    padding: spacing.pageX,
                    paddingBottom: 'calc(env(safe-area-inset-bottom) + 16px)',
                  }}
                  keyboardShouldPersistTaps="handled"
                >
                  {props.children}
                </Scroll>
              }
            >
              {(edit) => (
                <View
                  style={{
                    flex: 1,
                    paddingHorizontal: spacing.pageX,
                    paddingBottom: keyboardFrame().height > 0 ? 0 : 'env(safe-area-inset-bottom)',
                  }}
                >
                  <Input
                    testID="queue-message-editor"
                    autoFocus
                    multiline
                    submitBehavior="newline"
                    accessibilityLabel={tr('Edit queued message')}
                    value={edit().text}
                    disabled={busy()}
                    onCompositionChange={({ composing: active }) => composing.set(active)}
                    onChange={({ value }) => {
                      const current = editing();
                      if (current && current.text !== value)
                        editing.set({ ...current, text: value });
                    }}
                    style={{
                      ...type.body,
                      flex: 1,
                      minHeight: 0,
                      paddingVertical: 12,
                      color: token('foreground'),
                    }}
                  />
                  <If when={notice(edit())}>
                    {(message) => (
                      <Scroll
                        style={{ maxHeight: '45%' }}
                        keyboardShouldPersistTaps="handled"
                        keyboardDismissMode="interactive"
                      >
                        <Text style={{ ...type.footnote, color: token('destructive') }}>
                          {message()}
                        </Text>
                        <View
                          style={{
                            flexDirection: 'row',
                            flexWrap: 'wrap',
                            justifyContent: 'space-between',
                          }}
                        >
                          <If when={stale(edit()) && props.generation !== undefined && present()}>
                            <DockAction
                              label={latest(edit()) ? tr('Keep my edit') : tr('Review latest')}
                              disabled={busy() || composing()}
                              onPress={latest(edit()) ? acceptLatest : () => void reviewLatest()}
                            />
                          </If>
                          <DockAction
                            label={tr('Copy edit')}
                            onPress={() => void copy(edit().text, tr('Copied'))}
                          />
                        </View>
                        <If when={latest(edit())}>
                          {(current) => (
                            <View>
                              <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                                {tr('Current queued message')}
                              </Text>
                              <Text style={{ ...type.footnote, color: token('foreground') }}>
                                {current().message}
                              </Text>
                            </View>
                          )}
                        </If>
                      </Scroll>
                    )}
                  </If>
                </View>
              )}
            </If>
          </NavPage>
        )}
      </NavStack>
    </Dialog>
  );
}
