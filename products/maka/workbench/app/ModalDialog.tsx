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
  createAnimatedValue,
  Easing,
  platform,
  reduceMotion,
  signal,
  Text,
  untracked,
  View,
  windowSize,
  type JSX,
  type Signal,
  type ViewStyle,
} from 'nsh';
import { Dialog } from 'nsh/base';
import { dialogTop } from './chrome';
import {
  C,
  dialogElevation,
  durations,
  easeOut,
  lineWidth,
  radius,
  fontSizes,
  fontWeights,
} from './ui';

const OPEN_MODAL_SURFACES_KEY = Symbol.for('maka.workbench.openModalSurfaces');
type GlobalWithOpenModals = typeof globalThis & { [OPEN_MODAL_SURFACES_KEY]?: Signal<number> };
const openModalSurfaces = (): Signal<number> => {
  const host = globalThis as GlobalWithOpenModals;
  if (!host[OPEN_MODAL_SURFACES_KEY]) host[OPEN_MODAL_SURFACES_KEY] = signal(0);
  return host[OPEN_MODAL_SURFACES_KEY]!;
};
/** Whether any main-window modal dialog is currently open above the main shell. */
export const hasOpenModalSurface = () => openModalSurfaces()() > 0;

/**
 * Main-window modal `<Dialog>` wrapper: tracks mounted modal dialogs so page-level
 * `Escape` bindings (such as Settings) yield while any main-window dialog is open.
 */
export function WindowDialog(props: Parameters<typeof Dialog>[0]) {
  const modals = openModalSurfaces();
  modals.set(untracked(modals) + 1);
  cleanup(() => {
    modals.set(Math.max(0, untracked(modals) - 1));
  });
  return <Dialog {...props} />;
}

const WIDTHS = { alert: 400, form: 520, editor: 720 } as const;

/** Crisp entrance motion for dialog cards; instant under Reduce Motion or terminal idiom. */
export function useDialogEntrance(fromY = 6): ViewStyle {
  if (platform.idiom === 'terminal' || reduceMotion()) return {};
  const p = createAnimatedValue(0);
  void p.timing(1, { duration: durations.fast, easing: Easing.bezier(...easeOut) });
  cleanup(() => p.stop());
  return {
    opacity: p,
    transform: [
      { translateY: p.interpolate({ inputRange: [0, 1], outputRange: [fromY, 0] }) },
      { scale: p.interpolate({ inputRange: [0, 1], outputRange: [0.975, 1] }) },
    ],
  };
}

/**
 * A modal over the window: the scrim and the card every dialog shares. The
 * card keeps `surface`, the fill its controls' `raised` and `background` are
 * set against, and takes the floating family's line, radius and shadow. `onCancel` gets Escape; the caller closes.
 * `height` makes it fill the window up to that height, for editors;
 * a launcher opens an eighth of the window down so typing does not move it,
 * and a press on its scrim cancels it too: nothing typed there is lost.
 */
export function ModalDialog(props: {
  size: keyof typeof WIDTHS;
  role?: 'dialog' | 'alertdialog';
  accessibilityLabel?: string;
  accessibilityDescription?: string;
  height?: number;
  launcher?: boolean;
  onOpen?(): void;
  onCancel(): void;
  style?: ViewStyle;
  /** In the modal's scope but outside the card: menus its rows open. */
  outside?: JSX.Element;
  children: JSX.Element;
}) {
  const entrance = useDialogEntrance(props.launcher ? -4 : 6);
  return (
    <WindowDialog
      animation="none"
      role={props.role}
      accessibilityLabel={props.accessibilityLabel}
      accessibilityDescription={props.accessibilityDescription}
      closeOnEscape={false}
      closeOnBackdropPress={false}
      closeOnSwipe={false}
      onOpen={props.onOpen}
      onCancel={props.onCancel}
      backdropStyle={props.launcher ? { backgroundColor: C.scrim } : undefined}
      style={{
        flex: 1,
        justifyContent: props.launcher ? 'flex-start' : 'center',
        alignItems: 'center',
        padding: 16,
        paddingTop:
          props.launcher && windowSize().height >= 480 ? windowSize().height / 8 : dialogTop(16),
        ...(props.launcher ? { pointerEvents: 'box-none' } : { backgroundColor: C.scrim }),
      }}
    >
      <View
        style={{
          width: '100%',
          maxWidth: WIDTHS[props.size],
          maxHeight: props.height ?? '100%',
          minHeight: 0,
          ...(props.height === undefined ? {} : { flex: 1 }),
          padding: 16,
          gap: 16,
          ...dialogCardStyle(),
          ...entrance,
          ...props.style,
        }}
      >
        {props.children}
      </View>
      {props.outside}
    </WindowDialog>
  );
}

/** The card of a dialog that lays out its own scrim: `ModalDialog` uses it too. */
export const dialogCardStyle = () => ({
  ...(platform.idiom === 'terminal'
    ? { backgroundColor: C.surface, borderColor: C.line, borderRadius: radius(12) }
    : {
        backgroundColor: C.floating,
        borderColor: C.lineSoft,
        borderRadius: radius(24),
        boxShadow: dialogElevation(),
      }),
  borderWidth: lineWidth(),
});

/** The decision and its object as the title; `detail` adds only what changes it. */
export function DialogHeader(props: {
  title: string;
  icon?: JSX.Element;
  detail?: string;
  wrapTitle?: boolean;
}) {
  const title = (
    <Text
      role="header"
      style={[
        { ...textStyle, fontWeight: fontWeights.semibold, color: C.text, flexShrink: 1 },
        props.wrapTitle ? undefined : { numberOfLines: 2 },
      ]}
    >
      {props.title}
    </Text>
  );
  return (
    <View style={{ gap: 8 }}>
      <If when={props.icon} else={title}>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
          {props.icon}
          {title}
        </View>
      </If>
      <If when={props.detail}>
        <Text style={{ ...textStyle, color: C.secondary }}>{props.detail}</Text>
      </If>
    </View>
  );
}

/** Actions at the bottom right: Cancel, then the result. */
export function DialogFooter(props: { children: JSX.Element }) {
  return (
    <View
      style={{
        flexDirection: 'row',
        flexWrap: 'wrap',
        alignItems: 'center',
        justifyContent: 'flex-end',
        gap: 8,
      }}
    >
      {props.children}
    </View>
  );
}

const textStyle = { fontSize: fontSizes.body, lineHeight: platform.idiom === 'terminal' ? 16 : 20 };
