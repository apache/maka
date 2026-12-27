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
  keyboardFrame,
  reduceMotion,
  safeArea,
  Scroll,
  token,
  View,
  windowSize,
  type JSX,
} from 'nsh';
import { Dialog, Sheet } from 'nsh/base';
import { tr } from '../../locale';
import { spacing } from '../../theme/tokens';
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
  formAction?: { title: string; testID?: string; onPress: () => void };
  preventDismiss?: boolean;
  onCancel?: () => void;
}) {
  const dismissible = () => !props.busy && !props.preventDismiss;
  return (
    <Dialog
      open={props.open ?? true}
      presentation="pageSheet"
      animation={reduceMotion() ? 'none' : 'slide'}
      accessibilityLabel={props.title}
      detents={props.formAction ? ['large'] : ['medium', 'large']}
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
      <SheetHeader
        title={props.title}
        action={props.formAction?.title ?? tr('Done')}
        leadingAction={!!props.formAction}
        actionTestID={props.formAction?.testID}
        onPress={props.formAction?.onPress ?? props.onClose}
        disabled={props.busy}
      />
      {props.children}
    </Dialog>
  );
}
