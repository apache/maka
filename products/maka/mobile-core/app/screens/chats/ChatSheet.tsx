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

import {
  fontScale,
  keyboardFrame,
  platform,
  reduceMotion,
  safeArea,
  Scroll,
  Text,
  token,
  View,
  windowSize,
  type JSX,
} from 'nsh';
import { createNavStack, Dialog, NavPage, NavStack, Sheet } from 'nsh/base';
import { tr } from '../../locale';
import { spacing, type } from '../../theme/tokens';
import { SheetHeader } from '../../ui/SheetHeader';
import { ActionButton } from '../../ui';

export function ChatSheet(props: {
  title: string;
  scrollId: string;
  onClose: () => void;
  editing?: boolean;
  ownHeader?: boolean;
  children: JSX.Element;
}) {
  // A Sheet is laid out in the modal window, not in the owning page's insets.
  const insets = safeArea;
  const keyboardHeight = () => keyboardFrame().height;
  const availableHeight = () =>
    Math.max(0, windowSize().height - insets().top - (keyboardHeight() || insets().bottom));
  return (
    <Sheet
      open
      accessibilityLabel={props.title}
      closeOnSwipe={!props.editing}
      closeOnBackdropPress={!props.editing}
      closeOnEscape={!props.editing}
      onOpenChange={({ open }) => {
        if (!open) props.onClose();
      }}
      popupStyle={{
        backgroundColor: token('grouped-bg'),
        paddingVertical: 8,
        bottom: keyboardHeight() || undefined,
        borderCurve: 'continuous',
        paddingLeft: Math.max(spacing.pageX, insets().left),
        paddingRight: Math.max(spacing.pageX, insets().right),
        maxHeight: availableHeight(),
      }}
    >
      <If when={!props.ownHeader && !props.editing}>
        <View style={{ alignItems: 'flex-end', flexShrink: 0 }}>
          <ActionButton
            title={tr('Done')}
            variant="glassQuiet"
            compact
            minHeight={spacing.rowMinHeight}
            onPress={props.onClose}
          />
        </View>
      </If>
      <Scroll
        testID={props.scrollId}
        style={{ flexGrow: 1, flexShrink: 1, minHeight: 0 }}
        keyboardShouldPersistTaps="handled"
      >
        {props.children}
      </Scroll>
    </Sheet>
  );
}

export function ConversationSheet(props: {
  title: string;
  onClose: () => void;
  children: JSX.Element;
  busy?: boolean;
  open?: boolean;
  dismissAction?: 'done' | 'cancel';
  largeOnly?: boolean;
  formAction?: { title: string; testID?: string; onPress: () => void };
  formTrailing?: JSX.Element;
  confirm?: {
    title: string;
    accessibilityLabel: string;
    testID?: string;
    disabled: boolean;
    onPress: () => void;
  };
  preventDismiss?: boolean;
  onCancel?: () => void;
}) {
  const stacked = () => fontScale() > 1.2;
  const dismissible = () => !props.busy && !props.preventDismiss;
  if (platform.os === 'ios' && !props.formAction) {
    const nav = createNavStack(['details']);
    const action = props.dismissAction ?? 'done';
    const items = () => [
      {
        key: action,
        systemItem: action,
        label: action === 'cancel' ? tr('Cancel') : tr('Done'),
        disabled: props.busy,
        onPress: props.onClose,
      },
    ];
    return (
      <Dialog
        open={props.open ?? true}
        presentation="pageSheet"
        detents={props.largeOnly ? ['large'] : ['medium', 'large']}
        grabber
        animation={reduceMotion() ? 'none' : 'slide'}
        accessibilityLabel={props.title}
        closeOnSwipe={dismissible()}
        closeOnEscape={dismissible()}
        closeOnBackdropPress={dismissible()}
        onCancel={props.onCancel}
        onOpenChange={({ open }) => {
          if (!open) props.onClose();
        }}
        style={{ flex: 1 }}
      >
        <NavStack state={nav} style={{ flex: 1 }}>
          {() => (
            <NavPage
              title={props.title}
              style={{
                paddingLeft: 'env(safe-area-inset-left)',
                paddingRight: 'env(safe-area-inset-right)',
                flex: 1,
                backgroundColor: token('grouped-bg'),
                paddingBottom: 'env(keyboard-inset-height)',
              }}
              ios={{
                headerLeftItems: action === 'cancel' ? items() : [],
                headerRightItems: action === 'done' ? items() : [],
              }}
            >
              {props.children}
            </NavPage>
          )}
        </NavStack>
      </Dialog>
    );
  }
  return (
    <Dialog
      open={props.open ?? true}
      presentation="pageSheet"
      animation={reduceMotion() ? 'none' : 'slide'}
      accessibilityLabel={props.title}
      detents={props.formAction || props.largeOnly ? ['large'] : ['medium', 'large']}
      grabber
      closeOnSwipe={dismissible()}
      closeOnEscape={dismissible()}
      closeOnBackdropPress={dismissible()}
      onCancel={props.onCancel}
      onOpenChange={({ open }) => {
        if (!open) props.onClose();
      }}
      style={{
        flex: 1,
        minHeight: 0,
        paddingTop: 'calc(env(safe-area-inset-top) + 12px)',
        backgroundColor: token('grouped-bg'),
        paddingLeft: 'env(safe-area-inset-left)',
        paddingRight: 'env(safe-area-inset-right)',
        paddingBottom: props.formAction ? 'env(keyboard-inset-height)' : undefined,
      }}
    >
      <If
        when={props.formAction}
        else={
          <SheetHeader
            title={props.title}
            action={props.dismissAction === 'cancel' ? tr('Cancel') : tr('Done')}
            leadingAction={props.dismissAction === 'cancel'}
            onPress={props.onClose}
            disabled={props.busy}
          />
        }
      >
        <View
          style={{
            display: 'grid',
            gridTemplateColumns: stacked() ? 'repeat(2, minmax(0, 1fr))' : '28% minmax(0, 1fr) 28%',
            alignItems: 'center',
            paddingHorizontal: spacing.pageX,
            paddingVertical: 6,
            flexShrink: 0,
            gap: 4,
          }}
        >
          <View style={{ alignItems: 'flex-start' }}>
            <ActionButton
              title={props.formAction!.title}
              testID={props.formAction!.testID}
              fitTitle
              variant="quiet"
              compact
              pill
              minHeight={spacing.rowMinHeight}
              disabled={props.busy}
              onPress={props.formAction!.onPress}
            />
          </View>
          <Text
            role="header"
            style={{
              ...type.headline,
              gridRow: stacked() ? 2 : 1,
              gridColumn: stacked() ? '1 / -1' : 2,
              minWidth: 0,
              textAlign: 'center',
              color: token('foreground'),
            }}
          >
            {props.title}
          </Text>
          <View style={{ alignItems: 'flex-end' }}>
            <If when={props.confirm} else={props.formTrailing}>
              <ActionButton
                title={props.confirm!.title}
                accessibilityLabel={props.confirm!.accessibilityLabel}
                testID={props.confirm!.testID}
                fitTitle
                variant="glassPrimary"
                compact
                pill
                minHeight={spacing.rowMinHeight}
                disabled={props.confirm!.disabled}
                onPress={props.confirm!.onPress}
              />
            </If>
          </View>
        </View>
      </If>
      {props.children}
    </Dialog>
  );
}
