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
  Overlay,
  platform,
  signal,
  split,
  Text,
  untracked,
  View,
  windowSize,
  type JSX,
  type OverlayProps,
  type ViewStyle,
} from 'nsh';
import {
  Menu as BaseMenu,
  MenuItem as BaseMenuItem,
  MenuSeparator as BaseMenuSeparator,
  Popover as BasePopover,
  Presence,
  type Align,
  type MenuItemProps as BaseMenuItemProps,
  type MenuProps as BaseMenuProps,
  type MenuSeparatorProps as BaseMenuSeparatorProps,
  type Placement,
  type PopoverProps as BasePopoverProps,
} from 'nsh/base';
import { MOTION_TW, proportionalLineHeight, type ResolvedTheme } from '../tokens/index.ts';
import { resolveThemeCornerRadius } from '../runtime/contract.ts';
import { UiIcon, useResolvedTheme, useUiOverlays, useUiShared } from '../runtime/context.tsx';
import { resolveFloatingSurfaceStyle, resolveMenuItemRecipe } from './recipes.ts';

function dropdownTransformOrigin(placement: Placement = 'bottom', align: Align = 'start'): string {
  if (placement === 'bottom') {
    return align === 'end' ? '100% 0%' : align === 'center' ? '50% 0%' : '0% 0%';
  }
  if (placement === 'top') {
    return align === 'end' ? '100% 100%' : align === 'center' ? '50% 100%' : '0% 100%';
  }
  if (placement === 'right') {
    return align === 'end' ? '0% 100%' : align === 'center' ? '0% 50%' : '0% 0%';
  }
  return align === 'end' ? '100% 100%' : align === 'center' ? '100% 50%' : '100% 0%';
}

function dropdownOriginClass(placement: Placement = 'bottom', align: Align = 'start'): string {
  if (placement === 'bottom') {
    return align === 'end'
      ? 'origin-top-right'
      : align === 'center'
        ? 'origin-top'
        : 'origin-top-left';
  }
  if (placement === 'top') {
    return align === 'end'
      ? 'origin-bottom-right'
      : align === 'center'
        ? 'origin-bottom'
        : 'origin-bottom-left';
  }
  if (placement === 'right') {
    return align === 'end'
      ? 'origin-bottom-left'
      : align === 'center'
        ? 'origin-left'
        : 'origin-top-left';
  }
  return align === 'end'
    ? 'origin-bottom-right'
    : align === 'center'
      ? 'origin-right'
      : 'origin-top-right';
}

/**
 * Shared enter/exit transition and transformOrigin styles for floating popups (Popover, Menu, Select).
 * Includes `popupClass` so spreading onto `nsh/base` Popover/Menu/ContextMenu applies enter motion
 * and transformOrigin directly, while `popupEndingStyle` overrides exit duration to `overlayExit` (150ms).
 * Respects terminal and reducedMotion by omitting animations cleanly.
 */
export function dropdownMotionConfig(
  theme: ResolvedTheme,
  placement: Placement = 'bottom',
  align: Align = 'start',
): {
  popupClass?: string;
  popupTransitionStyle: ViewStyle;
  popupStartingStyle?: ViewStyle;
  popupEndingStyle?: ViewStyle;
} {
  if (theme.terminal || theme.reducedMotion) {
    return { popupTransitionStyle: {} };
  }
  const m = theme.motion;
  const dist = m.distanceEnter;
  const enterOffset: ViewStyle =
    placement === 'top'
      ? { translate: [0, dist] }
      : placement === 'right'
        ? { translate: [-dist, 0] }
        : placement === 'left'
          ? { translate: [dist, 0] }
          : { translate: [0, -dist] };
  return {
    popupClass: `${dropdownOriginClass(placement, align)} transition-[opacity,transform] duration-${m.overlayEnter} ${MOTION_TW.ease} ${MOTION_TW.reduce}`,
    popupTransitionStyle: {
      transformOrigin: dropdownTransformOrigin(placement, align),
      transition: `opacity ${m.overlayEnter}ms ${m.ease}, transform ${m.overlayEnter}ms ${m.ease}`,
    },
    popupStartingStyle: {
      opacity: 0,
      scale: m.scaleDropdownIn,
      ...enterOffset,
    },
    popupEndingStyle: {
      opacity: 0,
      scale: m.scaleDropdownOut,
      transition: `opacity ${m.overlayExit}ms ${m.easeExit}, transform ${m.overlayExit}ms ${m.easeExit}`,
    },
  };
}

/**
 * Shared enter/exit transition and transformOrigin styles for standalone `Overlay` popups.
 * Derived directly from `dropdownMotionConfig` so popovers, menus, and anchored overlays
 * share one motion contract and omit animations cleanly in terminal or reduced-motion modes.
 */
export function overlayMotionConfig(
  theme: ResolvedTheme,
  placement: Placement = 'bottom',
  align: Align = 'start',
): {
  style: ViewStyle;
  startingStyle?: ViewStyle;
  endingStyle?: ViewStyle;
} {
  const m = dropdownMotionConfig(theme, placement, align);
  return {
    style: m.popupTransitionStyle,
    ...(m.popupStartingStyle ? { startingStyle: m.popupStartingStyle } : {}),
    ...(m.popupEndingStyle ? { endingStyle: m.popupEndingStyle } : {}),
  };
}

/**
 * Shared floating surface container style for custom Select/Popover/Menu popups,
 * clamping width to the viewport on compact/web idioms and using `100%` on native desktop.
 */
export function floatingSurfaceStyle(
  theme?: ResolvedTheme,
  options?: { readonly padding?: number },
): ViewStyle {
  const resolved = theme ?? useResolvedTheme();
  const maxWidth =
    platform.idiom === 'desktop' && platform.os !== 'web'
      ? ('100%' as const)
      : Math.max(0, windowSize().width - 16);
  return resolveFloatingSurfaceStyle(resolved, {
    padding: options?.padding,
    maxWidth,
  });
}

export type PopoverProps = BasePopoverProps;

/**
 * Layer 3 popover built on `nsh/base` `Popover`.
 * Styled from `theme.surfaces.floating` with full enter/exit transitions and automatic
 * hover-peek sidebar hold via `UiContext.ui.overlays.holdHoverSidebar()`.
 */
export function Popover(props: PopoverProps): JSX.Element {
  const [own, rest] = split(props, ['popupStyle', 'onOpenChange']);
  const theme = () => useResolvedTheme();
  const overlays = useUiOverlays();
  const internalOpen = signal(Boolean(rest.defaultOpen));
  const isOpen = () => (rest.open !== undefined && rest.open !== null ? rest.open : internalOpen());

  effect(() => {
    if (!isOpen()) return;
    const release = overlays.holdHoverSidebar();
    cleanup(release);
  });

  const motionCfg = () =>
    dropdownMotionConfig(theme(), rest.placement ?? 'bottom', rest.align ?? 'center');

  const popupBaseStyle = (): ViewStyle => {
    const t = theme();
    const floating = t.surfaces.floating;
    return {
      backgroundColor: floating.background,
      borderColor: floating.border,
      borderWidth: floating.borderWidth,
      borderRadius: t.terminal ? 0 : resolveThemeCornerRadius(t, { kind: 'floating' }),
      padding: 8,
      ...(floating.boxShadow ? { boxShadow: floating.boxShadow } : {}),
      ...motionCfg().popupTransitionStyle,
    };
  };

  return (
    <BasePopover
      popupStartingStyle={motionCfg().popupStartingStyle}
      popupEndingStyle={motionCfg().popupEndingStyle}
      {...rest}
      popupStyle={[popupBaseStyle(), own.popupStyle]}
      onOpenChange={(event) => {
        internalOpen.set(event.open);
        own.onOpenChange?.(event);
      }}
    />
  );
}

export type MenuProps = BaseMenuProps;

/**
 * Layer 3 adaptive menu built directly on `nsh/base` `Menu` (`presentation="auto"` by default:
 * anchored popup on desktop/regular tablets, bottom sheet on compact/phones without platform
 * branching). Coordinates hover-peek sidebar holds via `UiContext.ui.overlays`.
 */
export function Menu(props: MenuProps): JSX.Element {
  const [own, rest] = split(props, ['popupStyle', 'backdropStyle', 'onOpenChange']);
  const theme = () => useResolvedTheme();
  const overlays = useUiOverlays();
  const internalOpen = signal(Boolean(rest.defaultOpen));
  const isOpen = () => (rest.open !== undefined && rest.open !== null ? rest.open : internalOpen());

  effect(() => {
    if (!isOpen()) return;
    const release = overlays.holdHoverSidebar();
    cleanup(release);
  });

  const motionCfg = () =>
    dropdownMotionConfig(theme(), rest.placement ?? 'bottom', rest.align ?? 'start');

  const popupBaseStyle = (): ViewStyle => {
    const t = theme();
    const floating = t.surfaces.floating;
    return {
      backgroundColor: floating.background,
      borderColor: floating.border,
      borderWidth: floating.borderWidth,
      borderRadius: t.terminal ? 0 : resolveThemeCornerRadius(t, { kind: 'floating' }),
      padding: 4,
      minWidth: t.terminal ? 18 : 168,
      ...(floating.boxShadow ? { boxShadow: floating.boxShadow } : {}),
      ...motionCfg().popupTransitionStyle,
    };
  };

  return (
    <BaseMenu
      presentation="auto"
      popupStartingStyle={motionCfg().popupStartingStyle}
      popupEndingStyle={motionCfg().popupEndingStyle}
      {...rest}
      backdropStyle={[{ backgroundColor: theme().colors.scrim }, own.backdropStyle]}
      popupStyle={[popupBaseStyle(), own.popupStyle]}
      onOpenChange={(event) => {
        internalOpen.set(event.open);
        own.onOpenChange?.(event);
      }}
    />
  );
}

export type MenuItemProps = Omit<BaseMenuItemProps, 'children'> & {
  label?: string;
  detail?: string;
  icon?: string;
  shortcut?: string;
  children?: JSX.Element;
};

/** Styled menu row using concentric inner corners, floating surface states, and 36pt touch targets. */
export function MenuItem(props: MenuItemProps): JSX.Element {
  const [own, rest] = split(props, [
    'label',
    'detail',
    'icon',
    'shortcut',
    'children',
    'style',
    'hoverStyle',
    'activeStyle',
    'focusVisibleStyle',
    'accessibilityLabel',
  ]);
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const isDanger = () => Boolean(rest.destructive);
  const itemRecipe = () =>
    resolveMenuItemRecipe(theme(), {
      destructive: isDanger(),
      disabled: Boolean(rest.disabled),
      popupPadding: 4,
    });
  const labelSize = () => theme().typography.fontSizes.secondary;
  const detailSize = () => theme().typography.fontSizes.small;
  const shortcutSize = () => theme().typography.fontSizes.caption;

  return (
    <BaseMenuItem
      {...rest}
      accessibilityLabel={own.accessibilityLabel ?? own.label ?? undefined}
      style={[
        {
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'flex-start',
          gap: 8,
          minHeight: shared.isTouchIdiom() && !theme().terminal ? 36 : theme().terminal ? 22 : 28,
          paddingHorizontal: 8,
          paddingVertical: 4,
          borderRadius: itemRecipe().rowRadius,
          ...(rest.disabled && !theme().terminal ? { opacity: 0.45 } : {}),
        },
        own.style,
      ]}
      hoverStyle={own.hoverStyle ?? { backgroundColor: itemRecipe().hoverBackgroundColor }}
      activeStyle={own.activeStyle ?? { backgroundColor: itemRecipe().pressBackgroundColor }}
      focusVisibleStyle={
        own.focusVisibleStyle ??
        (theme().terminal
          ? { backgroundColor: theme().colors.pressed }
          : {
              outlineWidth: 2,
              outlineStyle: 'solid',
              outlineColor: isDanger() ? itemRecipe().labelColor : theme().states.focusRing,
              outlineOffset: -2,
            })
      }
    >
      {own.children !== undefined ? (
        own.children
      ) : (
        <>
          <If when={Boolean(own.icon)}>
            <UiIcon name={own.icon!} size={14} color={() => itemRecipe().iconColor} />
          </If>
          <View style={{ flexGrow: 1, flexShrink: 1, gap: 1 }}>
            <If when={own.label !== undefined}>
              <Text
                style={{
                  fontSize: labelSize(),
                  lineHeight: proportionalLineHeight(labelSize(), theme().terminal),
                  color: itemRecipe().labelColor,
                  numberOfLines: 1,
                }}
              >
                {own.label}
              </Text>
            </If>
            <If when={Boolean(own.detail)}>
              <Text
                style={{
                  fontSize: detailSize(),
                  lineHeight: proportionalLineHeight(detailSize(), theme().terminal),
                  color: theme().surfaces.floating.foregrounds.muted,
                  numberOfLines: 1,
                }}
              >
                {own.detail}
              </Text>
            </If>
          </View>
          <If when={Boolean(own.shortcut)}>
            <Text
              style={{
                fontSize: shortcutSize(),
                lineHeight: proportionalLineHeight(shortcutSize(), theme().terminal),
                color: theme().surfaces.floating.foregrounds.muted,
              }}
            >
              {own.shortcut}
            </Text>
          </If>
          <If when={rest.checked === true}>
            <UiIcon
              name="check"
              size={13}
              color={() => theme().surfaces.floating.foregrounds.accentText}
            />
          </If>
        </>
      )}
    </BaseMenuItem>
  );
}

export type MenuSeparatorProps = BaseMenuSeparatorProps;

/** Hairline separator inside a `Menu`. */
export function MenuSeparator(props: MenuSeparatorProps): JSX.Element {
  const [own, rest] = split(props, ['style']);
  const theme = () => useResolvedTheme();
  return (
    <BaseMenuSeparator
      {...rest}
      style={[
        {
          height: theme().geometry.lineWidth,
          marginVertical: 4,
          marginHorizontal: 4,
          backgroundColor: theme().colors.lineSoft,
        },
        own.style,
      ]}
    />
  );
}

export type AnimatedOverlayProps = {
  open: boolean;
  anchor: OverlayProps['anchor'] | null | undefined;
  placement?: Placement;
  align?: Align;
  offset?: number;
  margin?: number;
  onPosition?: OverlayProps['onPosition'];
  onPressOutside?: OverlayProps['onPressOutside'];
  onCancel?: OverlayProps['onCancel'];
  onClosed?: () => void;
  accessibilityLabel?: string;
  style?: ViewStyle;
  children: JSX.Element;
};

/**
 * Keeps an anchored `Overlay` mounted on its last valid anchor through exit,
 * freezing pointer input while closing and degrading cleanly in terminal mode.
 */
export function AnimatedOverlay(props: AnimatedOverlayProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const phase = signal<'open' | 'closing' | 'closed'>('closed');
  const lastAnchor = signal<OverlayProps['anchor'] | null>(null);

  effect(() => {
    const t = theme();
    if (props.open && props.anchor != null) {
      lastAnchor.set(props.anchor);
      phase.set('open');
    } else if (untracked(phase) === 'open') {
      if (t.terminal || t.reducedMotion) {
        phase.set('closed');
        lastAnchor.set(null);
        props.onClosed?.();
      } else {
        phase.set('closing');
      }
    }
  });

  const motionCfg = () =>
    overlayMotionConfig(theme(), props.placement ?? 'bottom', props.align ?? 'start');

  return (
    <If when={phase() !== 'closed' && lastAnchor() != null}>
      <Overlay
        anchor={props.anchor ?? lastAnchor()!}
        closing={phase() === 'closing'}
        placement={props.placement}
        align={props.align}
        offset={props.offset}
        margin={props.margin}
        onPosition={props.onPosition}
        onPressOutside={
          props.onPressOutside
            ? (event) => {
                if (untracked(phase) === 'open') props.onPressOutside?.(event);
              }
            : undefined
        }
        onCancel={
          props.onCancel
            ? () => {
                if (untracked(phase) === 'open') props.onCancel?.();
              }
            : undefined
        }
        accessibilityLabel={props.accessibilityLabel}
        style={
          theme().terminal
            ? props.style
            : { backgroundColor: 'transparent', pointerEvents: 'box-none' }
        }
      >
        <If when={!theme().terminal} else={props.children}>
          <Presence
            when={phase() === 'open'}
            style={[
              motionCfg().style,
              props.style,
              phase() === 'open' ? undefined : { pointerEvents: 'none' },
            ]}
            startingStyle={motionCfg().startingStyle}
            endingStyle={motionCfg().endingStyle}
            onClose={() => {
              if (untracked(phase) === 'closing') {
                phase.set('closed');
                lastAnchor.set(null);
                props.onClosed?.();
              }
            }}
          >
            {props.children}
          </Presence>
        </If>
      </Overlay>
    </If>
  );
}
