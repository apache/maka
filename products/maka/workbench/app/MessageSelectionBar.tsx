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

import { signal, Text, View, type ViewStyle } from 'nsh';
import { Icon } from './Icon';
import { LoadingIndicator } from './Loading';
import { tr } from './locale';
import { isMessageExportSupported, type MessageExportFormat } from './MessageExportMenu';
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
  controlDisabledStyle,
  fontWeights,
  interactiveTransition,
  lineWidth,
  quietFocusStyle,
  radius,
  textTooltip,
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

export function MessageSelectCheckbox(props: {
  selected(): boolean;
  disabled?: boolean;
  onToggle(): void;
  style?: ViewStyle;
}) {
  const label = () => (props.selected() ? tr('Deselect message') : tr('Select message'));
  return (
    <Button
      surface="bare"
      accessibilityLabel={label()}
      tooltip={textTooltip(label)}
      disabled={props.disabled}
      selected={props.selected()}
      onPress={props.onToggle}
      focusVisibleStyle={quietFocusStyle()}
      disabledStyle={controlDisabledStyle}
      style={{
        ...interactiveTransition(),
        width: 28,
        height: 28,
        borderRadius: radius(8),
        alignItems: 'center',
        justifyContent: 'center',
        flexShrink: 0,
        ...props.style,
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
    </Button>
  );
}

export function MessageSelectionBar(props: {
  active(): boolean;
  selectedCount(): number;
  busy(): boolean;
  onExport(format: MessageExportFormat): void;
  onClear(): void;
  onCancel(): void;
  style?: ViewStyle;
}) {
  const exportDisabled = () => props.selectedCount() === 0 || props.busy();
  return (
    <If when={isMessageExportSupported() && props.active()}>
      <View
        style={{
          flexShrink: 0,
          borderTopWidth: lineWidth(),
          borderTopColor: C.lineSoft,
          backgroundColor: C.surface,
          paddingHorizontal: 16,
          paddingVertical: 10,
          ...props.style,
        }}
      >
        <View
          style={{
            width: '100%',
            flexDirection: 'row',
            flexWrap: 'wrap',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 8,
          }}
        >
          <View
            style={{
              flexDirection: 'row',
              flexWrap: 'wrap',
              alignItems: 'center',
              gap: 8,
              minWidth: 0,
            }}
          >
            <If when={props.busy()}>
              <LoadingIndicator size={13} color={C.muted} label={tr('Exporting…')} />
            </If>
            <Text
              style={{
                ...captionTextStyle,
                fontWeight: fontWeights.medium,
                color: C.text,
              }}
            >
              {tr('messageExport.selectedCount', { count: props.selectedCount() })}
            </Text>
            <If when={props.selectedCount() > 0}>
              <ActionButton
                label={tr('Clear selection')}
                tone="quiet"
                disabled={props.busy()}
                onPress={() => props.onClear()}
              />
            </If>
            <ActionButton
              label={tr('Cancel')}
              tone="quiet"
              disabled={props.busy()}
              onPress={() => props.onCancel()}
            />
          </View>
          <View
            style={{
              flexDirection: 'row',
              flexWrap: 'wrap',
              alignItems: 'center',
              gap: 6,
            }}
          >
            <ActionButton
              label={tr('Markdown')}
              accessibilityLabel={tr('Export as Markdown')}
              icon="markdown"
              disabled={exportDisabled()}
              onPress={() => props.onExport('markdown')}
            />
            <ActionButton
              label={tr('Plain text')}
              accessibilityLabel={tr('Export as plain text')}
              icon="text"
              disabled={exportDisabled()}
              onPress={() => props.onExport('text')}
            />
            <ActionButton
              label={tr('Copy image')}
              accessibilityLabel={tr('Copy as image')}
              icon="copy"
              disabled={exportDisabled()}
              onPress={() => props.onExport('copy_image')}
            />
            <ActionButton
              label={tr('Save image')}
              accessibilityLabel={tr('Save as image')}
              icon="download"
              tone="primary"
              disabled={exportDisabled()}
              onPress={() => props.onExport('save_image')}
            />
          </View>
        </View>
      </View>
    </If>
  );
}
