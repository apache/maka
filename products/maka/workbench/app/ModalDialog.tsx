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
  platform,
  safeArea,
  signal,
  split,
  Text,
  untracked,
  View,
  windowSize,
  type JSX,
  type Signal,
  type ViewStyle,
} from 'nsh';
import { Dialog, Presence, type DialogProps, type DialogChangeReason } from 'nsh/base';
import {
  FONT_SIZES,
  FONT_WEIGHTS,
  IconButton,
  lookRadius,
  MODAL_RADIUS,
  MOTION_TOKENS,
  Tooltip,
  useResolvedTheme,
} from '@maka-agent/ui';
import { dialogTop } from './chrome';
import { hasActiveHoldDictation, holdDictation } from './holdDictation';
import { tr } from './locale';

const prettyTextClass = platform.idiom === 'terminal' ? undefined : 'text-pretty';

/**
 * Shared enter/exit classes for modal dialogs and full-screen overlays.
 * Card scales 0.96 -> 1 with opacity (250ms in / 150ms out); empty on terminal.
 */
export function dialogMotionProps(): { startingClass?: string; endingClass?: string } {
  if (platform.idiom === 'terminal') return {};
  return {
    startingClass: `opacity-0 scale-[${MOTION_TOKENS.scaleModal}]`,
    endingClass: `opacity-0 scale-[${MOTION_TOKENS.scaleModal}] duration-${MOTION_TOKENS.overlayExit}`,
  };
}

const OPEN_MODAL_SURFACES_KEY = Symbol.for('maka.workbench.openModalSurfaces');
type GlobalWithOpenModals = typeof globalThis & { [OPEN_MODAL_SURFACES_KEY]?: Signal<number> };
const openModalSurfaces = (): Signal<number> => {
  const host = globalThis as GlobalWithOpenModals;
  if (!host[OPEN_MODAL_SURFACES_KEY]) host[OPEN_MODAL_SURFACES_KEY] = signal(0);
  return host[OPEN_MODAL_SURFACES_KEY]!;
};
export const hasOpenModalSurface = (insideDialog = false) =>
  openModalSurfaces()() > (insideDialog ? 1 : 0);

/**
 * Main-window modal `<Dialog>` wrapper: tracks mounted modal dialogs so page-level
 * `Escape` bindings (such as Settings) yield while any main-window dialog is open.
 */
export function WindowDialog(
  props: DialogProps & { startingClass?: string; endingClass?: string },
) {
  const [anim, dialog] = split(props, ['startingClass', 'endingClass']);
  if (anim.startingClass == null && anim.endingClass == null) {
    return (
      <If when={props.open !== false}>
        <MountedDialog {...dialog} />
      </If>
    );
  }

  const [body, host] = split(dialog, [
    'open',
    'children',
    'class',
    'style',
    'backdropClass',
    'backdropStyle',
    'backdropTestID',
    'onOpenChange',
    'onClose',
  ]);
  const theme = () => useResolvedTheme();
  const animated = () => !theme().terminal && !theme().reducedMotion;
  const phase = signal<'open' | 'closing' | 'closed'>('closed');
  const close = () => {
    if (untracked(phase) === 'open') phase.set('closing');
  };
  effect(() => {
    if (body.open !== false) phase.set('open');
    else close();
  });
  const cancel = ({ reason }: { reason: DialogChangeReason }) => {
    if (phase() !== 'open') return;
    host.onCancel?.({ reason });
    const allowed =
      reason === 'swipe'
        ? host.closeOnSwipe
        : reason === 'cancel'
          ? host.closeOnEscape
          : host.closeOnBackdropPress;
    if (allowed !== false) {
      close();
      body.onOpenChange?.({ open: false, reason });
    }
  };
  const duration = () =>
    phase() === 'open' ? theme().motion.overlayEnter : theme().motion.overlayExit;
  return (
    <If when={phase() !== 'closed'}>
      <MountedDialog
        {...host}
        animation="none"
        closeOnEscape={false}
        closeOnBackdropPress={false}
        closeOnSwipe={false}
        onCancel={cancel}
        style={{ flex: 1, pointerEvents: 'box-none' }}
      >
        <If when={body.backdropClass != null || body.backdropStyle != null}>
          <Presence
            when={phase() === 'open'}
            class={
              animated()
                ? `absolute inset-0 transition-opacity duration-${duration()} ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none`
                : 'absolute inset-0'
            }
            startingClass={!animated() || anim.startingClass == null ? undefined : 'opacity-0'}
            endingClass={
              !animated() || anim.endingClass == null
                ? undefined
                : `opacity-0 duration-${theme().motion.overlayExit}`
            }
            style={phase() === 'open' ? undefined : { pointerEvents: 'none' }}
          >
            <View
              testID={body.backdropTestID}
              class={`absolute inset-0 ${body.backdropClass ?? ''}`}
              style={[
                body.backdropStyle,
                phase() === 'open' ? undefined : { pointerEvents: 'none' },
              ]}
              focusable={false}
              accessibilityElementsHidden
              onPress={() => cancel({ reason: 'backdropPress' })}
            />
          </Presence>
        </If>
        <Presence
          when={phase() === 'open'}
          class={
            animated()
              ? `transition-[opacity,transform] duration-${duration()} ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none ${body.class ?? ''}`
              : body.class
          }
          style={[body.style, phase() === 'open' ? undefined : { pointerEvents: 'none' }]}
          startingClass={animated() ? anim.startingClass : undefined}
          endingClass={animated() ? anim.endingClass : undefined}
          onClose={() => {
            if (phase() === 'closing') {
              phase.set('closed');
              body.onClose?.();
            }
          }}
        >
          {body.children}
        </Presence>
      </MountedDialog>
    </If>
  );
}

/** Registers an open modal surface in the window's modal counter; returns an idempotent disposer. */
export function trackOpenModalSurface(): () => void {
  const modals = openModalSurfaces();
  modals.set(untracked(modals) + 1);
  let released = false;
  return () => {
    if (released) return;
    released = true;
    modals.set(Math.max(0, untracked(modals) - 1));
  };
}

function MountedDialog(props: DialogProps) {
  cleanup(trackOpenModalSurface());
  return <Dialog {...props} />;
}

const WIDTHS = { alert: 400, form: 520, editor: 720 } as const;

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
  open?: boolean;
  role?: 'dialog' | 'alertdialog';
  accessibilityLabel?: string;
  accessibilityDescription?: string;
  height?: number;
  launcher?: boolean;
  /** Whether clicking the backdrop scrim triggers `onCancel`. Defaults to `Boolean(props.launcher)`; opt in explicitly for read-only/browse modals so form and alert dialogs stay protected. Opting in also leaves the first control unfocused on opening: it is `DialogClose`, and `Enter` would press it. */
  dismissOnBackdrop?: boolean;
  backdropTestID?: string;
  onOpen?(): void;
  onClose?(): void;
  onCancel(): void;
  style?: ViewStyle;
  /** In the modal's scope but outside the card: menus its rows open. */
  outside?: JSX.Element;
  children: JSX.Element;
}) {
  const theme = () => useResolvedTheme();
  const insets = () => safeArea();
  const bottomInset = () => Math.max(insets().bottom, keyboardFrame().height);
  const dismissOnBackdrop = () => props.dismissOnBackdrop ?? Boolean(props.launcher);
  const terminal = () => theme().terminal;
  return (
    <WindowDialog
      open={props.open}
      {...dialogMotionProps()}
      class={props.launcher ? 'origin-top' : undefined}
      role={props.role}
      accessibilityLabel={props.accessibilityLabel}
      accessibilityDescription={props.accessibilityDescription}
      autoFocus={!props.dismissOnBackdrop}
      closeOnEscape={false}
      closeOnBackdropPress={false}
      closeOnSwipe={false}
      onOpen={props.onOpen}
      onClose={props.onClose}
      onCancel={({ reason }) => {
        if (reason === 'cancel' && hasActiveHoldDictation()) {
          holdDictation.cancelAll();
          return;
        }
        if (!dismissOnBackdrop() && reason === 'backdropPress') return;
        props.onCancel();
      }}
      backdropTestID={props.backdropTestID}
      backdropStyle={
        !terminal() || dismissOnBackdrop() ? { backgroundColor: theme().colors.scrim } : undefined
      }
      style={{
        flex: 1,
        justifyContent: props.launcher ? 'flex-start' : 'center',
        alignItems: 'center',
        paddingLeft: 16 + insets().left,
        paddingRight: 16 + insets().right,
        paddingBottom: 16 + bottomInset(),
        paddingTop:
          (props.launcher && windowSize().height >= 480
            ? Math.round(windowSize().height / 8)
            : dialogTop(16)) + insets().top,
        ...(!terminal() || dismissOnBackdrop()
          ? { pointerEvents: 'box-none' }
          : { backgroundColor: theme().colors.scrim }),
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
export const dialogCardStyle = () => {
  const theme = useResolvedTheme();
  const strongBorder = theme.highContrast || theme.geometry.lineWidth > 1;
  return {
    ...(theme.terminal
      ? {
          backgroundColor: theme.surfaces.modal.background,
          borderColor: theme.colors.line,
          borderRadius: 0,
        }
      : {
          backgroundColor: theme.surfaces.modal.background,
          borderColor: strongBorder ? theme.surfaces.modal.border : theme.colors.lineSoft,
          borderRadius: lookRadius(theme.look, MODAL_RADIUS),
          ...(theme.surfaces.modal.boxShadow ? { boxShadow: theme.surfaces.modal.boxShadow } : {}),
        }),
    borderWidth: theme.geometry.lineWidth,
  };
};

/** The decision and its object as the title; `detail` adds only what changes it. */
export function DialogHeader(props: {
  title: string;
  icon?: JSX.Element;
  trailing?: JSX.Element;
  detail?: string;
  wrapTitle?: boolean;
}) {
  const theme = () => useResolvedTheme();
  const headerTextStyle = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 20,
  });
  return (
    <View style={{ gap: 8 }}>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        {props.icon}
        <Text
          role="header"
          style={[
            {
              ...headerTextStyle(),
              fontWeight: FONT_WEIGHTS.semibold,
              color: theme().surfaces.modal.foregrounds.text,
              flexGrow: 1,
              flexShrink: 1,
            },
            props.wrapTitle ? undefined : { numberOfLines: 2 },
          ]}
        >
          {props.title}
        </Text>
        {props.trailing}
      </View>
      <If when={props.detail}>
        <Text
          class={prettyTextClass}
          style={{ ...headerTextStyle(), color: theme().surfaces.modal.foregrounds.secondary }}
        >
          {props.detail}
        </Text>
      </If>
    </View>
  );
}

/** Ends the title row of a dialog with nothing to submit, in place of a footer. */
export function DialogClose(props: { disabled?: boolean; onPress(): void }) {
  return (
    <IconButton
      icon="close"
      label={tr('Close')}
      emphasis="quiet"
      tooltip={<Tooltip content={tr('Close · Esc')} />}
      disabled={props.disabled}
      onPress={props.onPress}
      style={{ flexShrink: 0 }}
    />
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
