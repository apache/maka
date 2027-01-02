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
  signal,
  split,
  Text,
  untracked,
  View,
  type JSX,
  type ViewStyle,
} from 'nsh';
import {
  Dialog as BaseDialog,
  Presence,
  type DialogChangeReason,
  type DialogProps as BaseDialogProps,
} from 'nsh/base';
import { FONT_WEIGHTS, MOTION_TW, proportionalLineHeight } from '../tokens/index.ts';
import { useResolvedTheme, useUiOverlays } from '../runtime/context.tsx';
import { IconButton } from './Button.tsx';
import {
  MODAL_WIDTHS,
  resolveSheetDialogMotion,
  resolveSurfaceStyle,
  type ModalSize,
} from './recipes.ts';

export type ModalHeaderProps = {
  title: string;
  description?: string;
  icon?: JSX.Element;
  trailing?: JSX.Element;
  /** When true, allows long titles (e.g. destructive confirmation targets) to wrap without clamping. */
  wrapTitle?: boolean;
  onClose?: () => void;
  closeLabel?: string;
  closeDisabled?: boolean;
};

/** Standard modal dialog header with optional icon, description, and trailing close control. */
export function ModalHeader(props: ModalHeaderProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const titleSize = () => theme().typography.fontSizes.title;
  const descSize = () => theme().typography.fontSizes.secondary;
  return (
    <View style={{ gap: 6 }}>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <If when={props.icon !== undefined}>{props.icon}</If>
        <Text
          role="header"
          style={{
            flex: 1,
            minWidth: 0,
            fontSize: titleSize(),
            lineHeight: proportionalLineHeight(titleSize(), theme().terminal),
            fontWeight: FONT_WEIGHTS.semibold,
            color: theme().colors.text,
            ...(props.wrapTitle ? {} : { numberOfLines: 2 }),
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
            fontSize: descSize(),
            lineHeight: proportionalLineHeight(descSize(), theme().terminal),
            color: theme().colors.secondary,
          }}
        >
          {props.description}
        </Text>
      </If>
    </View>
  );
}

export type DialogProps = BaseDialogProps & {
  /** Optional Tailwind starting classes for `Presence` enter transitions (e.g. `opacity-0 scale-[0.96]`). */
  startingClass?: string;
  /** Optional Tailwind ending classes for `Presence` exit transitions. */
  endingClass?: string;
};

function TrackedBaseDialog(props: BaseDialogProps): JSX.Element {
  const [own, rest] = split(props, ['onOpen', 'onClose']);
  const overlays = useUiOverlays();
  const theme = () => useResolvedTheme();
  const animated = () => !theme().terminal && !theme().reducedMotion;
  let release: (() => void) | null = overlays.trackModalSurface();
  const releaseModal = () => {
    const fn = release;
    release = null;
    fn?.();
  };
  const acquireModal = () => {
    if (!release) release = overlays.trackModalSurface();
  };
  cleanup(releaseModal);
  return (
    <BaseDialog
      {...rest}
      animation={animated() ? rest.animation : 'none'}
      onOpen={(event) => {
        acquireModal();
        own.onOpen?.(event);
      }}
      onClose={() => {
        releaseModal();
        own.onClose?.();
      }}
    />
  );
}

/**
 * Layer 3 modal dialog host over `nsh/base` `Dialog`.
 * Automatically registers the open modal surface with `UiContext.ui.overlays.trackModalSurface()`,
 * disables native animations under `terminal` / `reducedMotion`, and drives optional `Presence`
 * backdrop + body enter/exit transitions strictly via theme motion tokens and `MOTION_TW`.
 */
export function Dialog(props: DialogProps): JSX.Element {
  const [anim, dialog] = split(props, ['startingClass', 'endingClass']);
  if (anim.startingClass == null && anim.endingClass == null) {
    return (
      <If when={props.open !== false}>
        <TrackedBaseDialog {...dialog} />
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
    if (untracked(phase) !== 'open') return;
    if (animated()) {
      phase.set('closing');
    } else {
      phase.set('closed');
      body.onClose?.();
    }
  };

  effect(() => {
    if (body.open !== false) phase.set('open');
    else close();
  });

  const cancel = ({ reason }: { reason: DialogChangeReason }) => {
    if (untracked(phase) !== 'open') return;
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
      <TrackedBaseDialog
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
                ? `absolute inset-0 transition-opacity duration-${duration()} ${MOTION_TW.ease} ${MOTION_TW.reduce}`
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
              ? `transition-[opacity,transform] duration-${duration()} ${MOTION_TW.ease} ${MOTION_TW.reduce} ${body.class ?? ''}`
              : body.class
          }
          style={[body.style, phase() === 'open' ? undefined : { pointerEvents: 'none' }]}
          startingClass={animated() ? anim.startingClass : undefined}
          endingClass={animated() ? anim.endingClass : undefined}
          onClose={() => {
            if (untracked(phase) === 'closing') {
              phase.set('closed');
              body.onClose?.();
            }
          }}
        >
          {body.children}
        </Presence>
      </TrackedBaseDialog>
    </If>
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
 * Explicitly sets `animation="none"` on `BaseDialog` so `reducedMotion` is strictly respected,
 * drives enter/exit transitions through theme motion tokens, and coordinates open-modal state
 * with the host UI root via `UiContext.ui.overlays.trackModalSurface()`.
 */
export function ModalDialog(props: ModalDialogProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const overlays = useUiOverlays();
  const open = () => props.open !== false;
  const dismissOnBackdrop = () => Boolean(props.dismissOnBackdrop);
  const animated = () => !theme().terminal && !theme().reducedMotion;
  const phase = signal<'open' | 'closing' | 'closed'>(open() ? 'open' : 'closed');

  effect(() => {
    if (open()) {
      phase.set('open');
      return;
    }
    if (untracked(phase) === 'open') {
      if (animated()) {
        phase.set('closing');
      } else {
        phase.set('closed');
        props.onClose?.();
      }
    }
  });

  effect(() => {
    if (phase() === 'closed') return;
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
    if (untracked(phase) !== 'open') return;
    if (!dismissOnBackdrop() && reason === 'backdropPress') return;
    props.onCancel();
  };

  const backdropFill: ViewStyle = {
    position: 'absolute',
    top: 0,
    right: 0,
    bottom: 0,
    left: 0,
  };

  return (
    <If when={phase() !== 'closed'}>
      <BaseDialog
        open
        animation="none"
        testID={props.testID}
        role={props.role ?? 'dialog'}
        accessibilityLabel={props.accessibilityLabel ?? props.title}
        accessibilityDescription={props.accessibilityDescription ?? props.description}
        autoFocus={!dismissOnBackdrop()}
        closeOnEscape={false}
        closeOnBackdropPress={false}
        closeOnSwipe={false}
        onOpen={props.onOpen}
        onCancel={handleCancel}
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
        <Presence
          when={phase() === 'open'}
          startingStyle={animated() ? { opacity: 0 } : undefined}
          endingStyle={
            animated()
              ? {
                  opacity: 0,
                  transition: `opacity ${theme().motion.overlayExit}ms ${theme().motion.easeExit}`,
                }
              : undefined
          }
          style={{
            ...backdropFill,
            ...(animated()
              ? {
                  transition:
                    phase() === 'open'
                      ? `opacity ${theme().motion.overlayEnter}ms ${theme().motion.ease}`
                      : `opacity ${theme().motion.overlayExit}ms ${theme().motion.easeExit}`,
                }
              : {}),
            ...(phase() === 'open' ? {} : { pointerEvents: 'none' }),
          }}
        >
          <View
            testID={props.backdropTestID}
            style={{
              ...backdropFill,
              backgroundColor: theme().colors.scrim,
              ...(phase() === 'open' ? {} : { pointerEvents: 'none' }),
            }}
            focusable={false}
            accessibilityElementsHidden
            onPress={() => handleCancel({ reason: 'backdropPress' })}
          />
        </Presence>
        <Presence
          when={phase() === 'open'}
          startingStyle={animated() ? { opacity: 0, scale: theme().motion.scaleModal } : undefined}
          endingStyle={
            animated()
              ? {
                  opacity: 0,
                  scale: theme().motion.scaleModal,
                  transition: `opacity ${theme().motion.overlayExit}ms ${theme().motion.easeExit}, transform ${theme().motion.overlayExit}ms ${theme().motion.easeExit}`,
                }
              : undefined
          }
          onClose={() => {
            if (untracked(phase) === 'closing') {
              phase.set('closed');
              props.onClose?.();
            }
          }}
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
              ...(animated()
                ? {
                    transition:
                      phase() === 'open'
                        ? `opacity ${theme().motion.overlayEnter}ms ${theme().motion.ease}, transform ${theme().motion.overlayEnter}ms ${theme().motion.ease}`
                        : `opacity ${theme().motion.overlayExit}ms ${theme().motion.easeExit}, transform ${theme().motion.overlayExit}ms ${theme().motion.easeExit}`,
                  }
                : {}),
              ...(phase() === 'open' ? {} : { pointerEvents: 'none' }),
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
        </Presence>
      </BaseDialog>
    </If>
  );
}

export type SheetDialogProps = BaseDialogProps;

/**
 * Layer 3 native presentation dialog primitive over `nsh/base` `Dialog` for mobile
 * `pageSheet`, `formSheet`, and `fullScreen` presentations. Enforces reduced-motion
 * accessibility (disabling slide/fade animations and iOS zoom transitions) and tracks
 * open modal surfaces with `UiContext.ui.overlays.trackModalSurface()`.
 */
export function SheetDialog(props: SheetDialogProps): JSX.Element {
  const [own, rest] = split(props, ['open', 'presentation', 'animation', 'ios', 'children']);
  const theme = () => useResolvedTheme();
  const overlays = useUiOverlays();
  const isOpen = () => own.open !== false;
  const motion = () =>
    resolveSheetDialogMotion({
      presentation: own.presentation,
      animation: own.animation,
      ios: own.ios,
      reducedMotion: theme().reducedMotion || theme().terminal,
    });

  effect(() => {
    if (!isOpen()) return;
    const release = overlays.trackModalSurface();
    cleanup(release);
  });

  return (
    <BaseDialog
      {...rest}
      open={own.open}
      presentation={own.presentation}
      animation={motion().animation}
      ios={motion().ios}
    >
      {own.children}
    </BaseDialog>
  );
}
