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

import { computed, effect, keymap, signal, Text, View, type ViewRef, type ViewStyle } from 'nsh';
import { Icon } from './Icon';
import { LoadingIndicator } from './Loading';
import { tr } from './locale';
import type { ExportMessage } from './messageExport';
import {
  createMessageExporter,
  isMessageExportSupported,
  type MessageExportFormat,
} from './MessageExportMenu';
import {
  clearMessageExportSelection,
  createInitialMessageExportSelection,
  enterMessageExportSelection,
  exitMessageExportSelection,
  exitMessageExportSelectionIfEpoch,
  toggleMessageExportSelection,
  type MessageExportSelectionState,
} from './messageExportSelectionCore';
import {
  ActionButton,
  Button,
  C,
  captionTextStyle,
  COMPOSER_CORNER,
  composerColumnStyle,
  composerFieldStyle,
  controlDisabledStyle,
  fontWeights,
  interactiveTransition,
  lineWidth,
  quietFocusStyle,
  radius,
} from './ui';

const EMPTY_SELECTED_IDS: ReadonlySet<string> = new Set();

export interface MessageMultiSelectHandle {
  active(): boolean;
  busy(): boolean;
  epoch(): number | null;
  selectedIds(): ReadonlySet<string>;
  isSelected(id: string): boolean;
  enter(initialId?: string): void;
  toggle(id: string): void;
  clear(): void;
  exit(expectedEpoch?: number): void;
}

export function createMessageMultiSelect(options?: {
  busy?: () => boolean;
  onEnter?: () => void;
}): MessageMultiSelectHandle {
  const state = signal<MessageExportSelectionState>(createInitialMessageExportSelection());
  let nextEpoch = 0;
  const isBusy = () => Boolean(options?.busy?.());

  return {
    active: () => isMessageExportSupported() && state().kind === 'selecting',
    busy: isBusy,
    epoch: () => {
      const current = state();
      return current.kind === 'selecting' ? current.epoch : null;
    },
    selectedIds: () => {
      const current = state();
      return current.kind === 'selecting' ? current.selectedIds : EMPTY_SELECTED_IDS;
    },
    isSelected: (id: string) => {
      if (!isMessageExportSupported()) return false;
      const current = state();
      return current.kind === 'selecting' && current.selectedIds.has(id);
    },
    enter(initialId?: string) {
      if (!isMessageExportSupported()) return;
      nextEpoch += 1;
      state.set(enterMessageExportSelection(initialId, nextEpoch));
      options?.onEnter?.();
    },
    toggle(id: string) {
      if (!isMessageExportSupported() || isBusy()) return;
      state.set(toggleMessageExportSelection(state(), id));
    },
    clear() {
      if (isBusy()) return;
      state.set(clearMessageExportSelection(state()));
    },
    exit(expectedEpoch?: number) {
      const current = state();
      if (current.kind === 'idle') return;
      if (expectedEpoch !== undefined) {
        state.set(exitMessageExportSelectionIfEpoch(current, expectedEpoch));
        return;
      }
      state.set(exitMessageExportSelection());
    },
  };
}

export interface MessageBatchExportControllerOptions {
  focused(): boolean;
  canSelect?(): boolean;
  canHandleEscape?(): boolean;
  resetKey?(): unknown;
  countSelected(selectedIds: ReadonlySet<string>): number;
  resolveMessages(
    selectedIds: ReadonlySet<string>,
    stillAlive: () => boolean,
  ): Promise<ExportMessage[] | null> | ExportMessage[] | null;
  conversationTitle?: () => string | undefined;
}

export interface MessageBatchExportController {
  readonly selection: MessageMultiSelectHandle;
  active(): boolean;
  busy(): boolean;
  selectedCount(): number;
  run(format: MessageExportFormat): Promise<void>;
  clear(): void;
  exit(expectedEpoch?: number): void;
  readonly cancelRef: (node: ViewRef) => void;
}

export function createMessageBatchExportController(
  options: MessageBatchExportControllerOptions,
): MessageBatchExportController {
  let cancelButton: ViewRef | null = null;
  const focusCancel = () => {
    cancelButton?.focus();
  };

  // Hosted on the stable container owner so exiting selection mode or closing
  // menus never aborts an in-flight batch export.
  const exporter = createMessageExporter(
    (stillAlive) => options.resolveMessages(selection.selectedIds(), stillAlive),
    options.conversationTitle,
  );
  const selection = createMessageMultiSelect({
    busy: exporter.busy,
    onEnter: focusCancel,
  });

  const selectedCount = computed(() => {
    if (!selection.active()) return 0;
    const ids = selection.selectedIds();
    if (ids.size === 0) return 0;
    return options.countSelected(ids);
  });

  const run = async (format: MessageExportFormat): Promise<void> => {
    const epoch = selection.epoch();
    if (epoch === null) return;
    const outcome = await exporter.run(format);
    if (outcome === 'completed') {
      selection.exit(epoch);
    } else if (selection.epoch() === epoch) {
      // Disabling bar buttons while busy drops focus off the pressed button; restore
      // focus to Cancel when selection remains open after cancel/failure.
      focusCancel();
    }
  };

  const hasResetKey = options.resetKey !== undefined;
  let initializedResetKey = false;
  let previousResetKey: unknown;
  effect(() => {
    const allowed = options.canSelect ? options.canSelect() : true;
    const nextKey = hasResetKey ? options.resetKey!() : undefined;
    if (!allowed) {
      if (hasResetKey) {
        initializedResetKey = true;
        previousResetKey = nextKey;
      }
      selection.exit();
      return;
    }
    if (hasResetKey) {
      if (initializedResetKey && !Object.is(previousResetKey, nextKey)) {
        selection.exit();
      }
      initializedResetKey = true;
      previousResetKey = nextKey;
    }
  });

  effect(() => {
    if (
      isMessageExportSupported() &&
      options.focused() &&
      (options.canSelect ? options.canSelect() : true) &&
      (options.canHandleEscape ? options.canHandleEscape() : true) &&
      selection.active() &&
      !exporter.busy()
    ) {
      return keymap.bind('escape', () => selection.exit(), { when: 'notEditing' });
    }
  });

  return {
    selection,
    active: selection.active,
    busy: exporter.busy,
    selectedCount,
    run,
    clear: () => {
      selection.clear();
      // Clear selection unmounts itself once count drops to 0; keep focus on Cancel.
      focusCancel();
    },
    exit: (expectedEpoch?: number) => selection.exit(expectedEpoch),
    cancelRef: (node: ViewRef) => {
      cancelButton = node;
    },
  };
}

export function MessageSelectCheckbox(props: {
  selected(): boolean;
  disabled?: boolean;
  onToggle(): void;
  style?: ViewStyle;
}) {
  const label = () => (props.selected() ? tr('Deselect message') : tr('Select message'));
  return (
    <>
      <View
        style={{
          width: 28,
          height: 28,
          flexShrink: 0,
          ...props.style,
          alignItems: 'center',
          justifyContent: 'center',
        }}
      >
        <View
          style={{
            width: 18,
            height: 18,
            borderRadius: radius(5),
            borderWidth: props.selected() ? 0 : Math.max(1.5, lineWidth()),
            borderColor: props.selected() ? C.accent : C.line,
            backgroundColor: props.selected() ? C.accent : C.surface,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <If when={props.selected()}>
            <Icon name="check" size={12} color={C.onAction} />
          </If>
        </View>
      </View>
      <Button
        surface="subtle"
        accessibilityLabel={label()}
        disabled={props.disabled}
        selected={props.selected()}
        onPress={props.onToggle}
        focusVisibleStyle={quietFocusStyle()}
        disabledStyle={controlDisabledStyle}
        style={{
          ...interactiveTransition(),
          position: 'absolute',
          top: 0,
          right: 0,
          bottom: 0,
          left: 0,
          zIndex: 1,
          borderRadius: radius(12),
        }}
      />
    </>
  );
}

export function MessageSelectionBar(props: {
  controller: MessageBatchExportController;
  onForward?(): void;
  style?: ViewStyle;
}) {
  const disabled = () => props.controller.selectedCount() === 0 || props.controller.busy();
  return (
    <If when={isMessageExportSupported() && props.controller.active()}>
      <View style={{ ...composerColumnStyle, flexShrink: 0, marginBottom: 12, ...props.style }}>
        <View
          style={{
            ...composerFieldStyle(false, true),
            borderRadius: radius(COMPOSER_CORNER),
            paddingHorizontal: 10,
            paddingVertical: 9,
            flexDirection: 'row',
            flexWrap: 'wrap',
            alignItems: 'center',
            gap: 6,
          }}
        >
          <View
            style={{
              flexDirection: 'row',
              flexWrap: 'wrap',
              alignItems: 'center',
              gap: 4,
              maxWidth: '100%',
            }}
          >
            <If when={props.controller.busy()}>
              <LoadingIndicator size={13} color={C.muted} label={tr('Exporting…')} />
            </If>
            <Text
              style={{
                ...captionTextStyle,
                fontWeight: fontWeights.medium,
                color: C.text,
              }}
            >
              {tr('messageExport.selectedCount', { count: props.controller.selectedCount() })}
            </Text>
            <If when={props.controller.selectedCount() > 0}>
              <ActionButton
                label={tr('Clear selection')}
                tone="quiet"
                disabled={props.controller.busy()}
                onPress={() => props.controller.clear()}
              />
            </If>
            <ActionButton
              ref={props.controller.cancelRef}
              autoFocus
              label={tr('Cancel')}
              tone="quiet"
              disabled={props.controller.busy()}
              onPress={() => props.controller.exit()}
            />
          </View>
          <View
            style={{
              flexDirection: 'row',
              flexWrap: 'wrap',
              alignItems: 'center',
              marginLeft: 'auto',
              maxWidth: '100%',
              gap: 6,
            }}
          >
            <ActionButton
              label={tr('Markdown')}
              accessibilityLabel={tr('Export as Markdown')}
              icon="markdown"
              tone="quiet"
              disabled={disabled()}
              onPress={() => void props.controller.run('markdown')}
            />
            <ActionButton
              label={tr('Plain text')}
              accessibilityLabel={tr('Export as plain text')}
              icon="text"
              tone="quiet"
              disabled={disabled()}
              onPress={() => void props.controller.run('text')}
            />
            <ActionButton
              label={tr('Copy image')}
              accessibilityLabel={tr('Copy as image')}
              icon="copy"
              tone="quiet"
              disabled={disabled()}
              onPress={() => void props.controller.run('copy_image')}
            />
            <ActionButton
              label={tr('Save image')}
              accessibilityLabel={tr('Save as image')}
              icon="download"
              tone={props.onForward ? 'quiet' : 'primary'}
              disabled={disabled()}
              onPress={() => void props.controller.run('save_image')}
            />
            <If when={props.onForward}>
              <ActionButton
                label={tr('Forward to conversation')}
                icon="arrow"
                tone="primary"
                disabled={disabled()}
                onPress={() => props.onForward?.()}
              />
            </If>
          </View>
        </View>
      </View>
    </If>
  );
}
