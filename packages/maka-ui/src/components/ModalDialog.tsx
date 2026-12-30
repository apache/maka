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
  cleanup,
  effect,
  keyboardFrame,
  safeArea,
  Text,
  View,
  type JSX,
  type ViewStyle,
} from 'nsh';
import { Dialog as BaseDialog, type DialogChangeReason } from 'nsh/base';
import { FONT_WEIGHTS } from '../tokens/index.ts';
import { useResolvedTheme, useUiOverlays } from '../runtime/context.tsx';
import { IconButton } from './Button.tsx';
import { MODAL_WIDTHS, resolveSurfaceStyle, type ModalSize } from './recipes.ts';

export type ModalHeaderProps = {
  title: string;
  description?: string;
  icon?: JSX.Element;
  trailing?: JSX.Element;
  onClose?: () => void;
  closeLabel?: string;
  closeDisabled?: boolean;
};

/** Standard modal dialog header with optional icon, description, and trailing close control. */
export function ModalHeader(props: ModalHeaderProps): JSX.Element {
  const theme = () => useResolvedTheme();
  return (
    <View style={{ gap: 6 }}>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <If when={props.icon !== undefined}>{props.icon}</If>
        <Text
          role="header"
          style={{
            flex: 1,
            minWidth: 0,
            fontSize: theme().typography.fontSizes.title,
            lineHeight: 22,
            fontWeight: FONT_WEIGHTS.semibold,
            color: theme().colors.text,
            numberOfLines: 2,
          }}
        >
          {props.title}
        </Text>
        <If when={props.trailing !== undefined}>{props.trailing}</If>
        <If when={props.onClose !== undefined}>
          <IconButton
            icon="close"
            label={props.closeLabel ?? 'Close'}
            disabled={props.closeDisabled}
            onPress={props.onClose}
          />
        </If>
      </View>
      <If when={Boolean(props.description)}>
        <Text
          style={{
            fontSize: theme().typography.fontSizes.secondary,
            lineHeight: 19,
            color: theme().colors.secondary,
          }}
        >
          {props.description}
        </Text>
      </If>
    </View>
  );
}

export type ModalFooterProps = {
  children: JSX.Element;
  style?: ViewStyle;
};

/** Right-aligned wrapping action footer for modal dialogs. */
export function ModalFooter(props: ModalFooterProps): JSX.Element {
  return (
    <View
      style={[
        {
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'flex-end',
          flexWrap: 'wrap',
          gap: 8,
        },
        props.style,
      ]}
    >
      {props.children}
    </View>
  );
}

export type ModalDialogProps = {
  open?: boolean;
  size?: ModalSize;
  role?: 'dialog' | 'alertdialog';
  title?: string;
  description?: string;
  headerTrailing?: JSX.Element;
  footer?: JSX.Element;
  /** Whether clicking the backdrop scrim invokes `onCancel` (defaults to `false` to protect forms). */
  dismissOnBackdrop?: boolean;
  onOpen?: () => void;
  onClose?: () => void;
  onCancel: () => void;
  accessibilityLabel?: string;
  accessibilityDescription?: string;
  testID?: string;
  backdropTestID?: string;
  style?: ViewStyle;
  children: JSX.Element;
};

/**
 * Layer 3 modal dialog primitive over `nsh/base` `Dialog`.
 * Uses PR 1 modal surface/radius tokens (`24 pt` GUI / `12 pt` terminal) and coordinates
 * open-modal state with the host UI root via `UiContext.ui.overlays.trackModalSurface()`.
 */
export function ModalDialog(props: ModalDialogProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const overlays = useUiOverlays();
  const open = () => props.open !== false;
  const dismissOnBackdrop = () => Boolean(props.dismissOnBackdrop);

  effect(() => {
    if (!open()) return;
    const release = overlays.trackModalSurface();
    cleanup(release);
  });

  const insets = () => safeArea();
  const bottomInset = () => Math.max(insets().bottom, keyboardFrame().height);
  const cardSurface = () =>
    resolveSurfaceStyle(theme(), {
      level: 'modal',
      bordered: true,
      radius: { kind: 'modal', terminal: theme().terminal },
    });

  const handleCancel = ({ reason }: { reason: DialogChangeReason }) => {
    if (!dismissOnBackdrop() && reason === 'backdropPress') return;
    props.onCancel();
  };

  return (
    <If when={open()}>
      <BaseDialog
        open
        testID={props.testID}
        backdropTestID={props.backdropTestID}
        role={props.role ?? 'dialog'}
        accessibilityLabel={props.accessibilityLabel ?? props.title}
        accessibilityDescription={props.accessibilityDescription ?? props.description}
        autoFocus={!dismissOnBackdrop()}
        closeOnEscape={false}
        closeOnBackdropPress={false}
        closeOnSwipe={false}
        onOpen={props.onOpen}
        onClose={props.onClose}
        onCancel={handleCancel}
        backdropStyle={{ backgroundColor: theme().colors.scrim }}
        style={{
          flex: 1,
          justifyContent: 'center',
          alignItems: 'center',
          paddingLeft: 16 + insets().left,
          paddingRight: 16 + insets().right,
          paddingTop: 16 + insets().top,
          paddingBottom: 16 + bottomInset(),
          pointerEvents: 'box-none',
        }}
      >
        <View
          style={[
            {
              width: '100%',
              maxWidth: MODAL_WIDTHS[props.size ?? 'md'],
              maxHeight: '100%',
              minHeight: 0,
              padding: 16,
              gap: 16,
              backgroundColor: cardSurface().backgroundColor,
              borderColor: cardSurface().borderColor,
              borderWidth: cardSurface().borderWidth,
              borderRadius: cardSurface().borderRadius,
              ...(cardSurface().boxShadow ? { boxShadow: cardSurface().boxShadow } : {}),
            },
            props.style,
          ]}
        >
          <If when={Boolean(props.title)}>
            <ModalHeader
              title={props.title!}
              description={props.description}
              trailing={props.headerTrailing}
              onClose={dismissOnBackdrop() ? props.onCancel : undefined}
            />
          </If>
          {props.children}
          <If when={props.footer !== undefined}>
            <ModalFooter>{props.footer!}</ModalFooter>
          </If>
        </View>
      </BaseDialog>
    </If>
  );
}
