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

import { split, Text, View, type JSX, type TextStyle, type ViewRef, type ViewStyle } from 'nsh';
import { Button as BaseButton, Presence } from 'nsh/base';
import { proportionalLineHeight } from '../tokens/index.ts';
import { UiIcon, useResolvedTheme, useUiShared } from '../runtime/context.tsx';
import {
  resolveButtonRecipe,
  type ButtonEmphasis,
  type ButtonPressScale,
  type ButtonSize,
  type ButtonTone,
  type ControlSurface,
} from './recipes.ts';
import { Tooltip, type TooltipPlacement } from './Tooltip.tsx';
import { useDelayedLoading } from './useDelayedLoading.ts';

type BaseButtonProps = Parameters<typeof BaseButton>[0];
type ButtonForwardProps = Omit<
  BaseButtonProps,
  'hoverStyle' | 'activeStyle' | 'tooltip' | 'children'
>;

export type ButtonProps = ButtonForwardProps & {
  /**
   * Orthogonal visual emphasis (default `'default'`).
   * Separated from `tone` so `primary + danger`, `quiet + danger`, etc. compose cleanly.
   */
  emphasis?: ButtonEmphasis;
  /** Orthogonal semantic tone (default `'neutral'`). */
  tone?: ButtonTone;
  /** Control height tier (default `'md'`). */
  size?: ButtonSize;
  /** Backing surface context (default `'panel'`; pass `'canvas'` on dark/custom chrome sidebars). */
  surface?: ControlSurface;
  /** Optional opaque backing color (e.g. tinted card fill) for rest/hover/press contrast solving. */
  backdrop?: string;
  /** Optional text label; alternatively pass custom `children`. */
  label?: string;
  /** Optional leading host icon name resolved via `UiContext.ui.icon`. */
  icon?: string;
  /** Optional trailing host icon name resolved via `UiContext.ui.icon`. */
  trailingIcon?: string;
  /**
   * Async action in flight: suppresses clicks, locks width, and reveals a spinner
   * after 300ms (with 500ms minimum hold) to prevent layout shift and flicker.
   */
  loading?: boolean;
  /** Optional override for `emphasis="default"` base fill so hover/press OKLab layers match. */
  fill?: string;
  /** Active press micro-scale override. */
  pressScale?: ButtonPressScale;
  /** Tooltip string or custom Tooltip element. */
  tooltip?: string | JSX.Element;
  tooltipPlacement?: TooltipPlacement;
  /** Stretch button and its inner content wrapper to 100% width (e.g. interactive list rows). */
  fullWidth?: boolean;
  /** Optional auto-focus on mount. */
  autoFocus?: boolean;
  textStyle?: TextStyle;
  children?: JSX.Element;
} & (
    | { hoverStyle?: undefined; activeStyle?: undefined }
    | { hoverStyle: BaseButtonProps['hoverStyle']; activeStyle: BaseButtonProps['activeStyle'] }
  );

const LOADING_SWAP_MS = 200;

function pressScaleValue(
  scale: ButtonPressScale,
  theme: ReturnType<typeof useResolvedTheme>,
): number | null {
  if (theme.terminal || theme.reducedMotion || scale === 'none') return null;
  if (scale === 'icon') return theme.motion.pressScaleIcon;
  return theme.motion.pressScale;
}

/**
 * Layer 3 orthogonal Button primitive over `nsh/base` `Button`.
 * - Splits visual `emphasis` (`primary | default | subtle | quiet | bare`) from `tone` (`neutral | danger`).
 * - Built-in 300ms delayed loading with width lock (label remains mounted under opacity 0).
 * - Intentionally does NOT enforce Single Primary CTA here (reserved for PR 3 Task Patterns).
 */
export function Button(props: ButtonProps): JSX.Element {
  const [own, rest] = split(
    props as ButtonProps & {
      hoverStyle?: BaseButtonProps['hoverStyle'];
      activeStyle?: BaseButtonProps['activeStyle'];
    },
    [
      'emphasis',
      'tone',
      'size',
      'surface',
      'backdrop',
      'label',
      'icon',
      'trailingIcon',
      'loading',
      'fill',
      'pressScale',
      'tooltip',
      'tooltipPlacement',
      'fullWidth',
      'autoFocus',
      'textStyle',
      'children',
      'style',
      'hoverStyle',
      'activeStyle',
      'focusVisibleStyle',
      'disabledStyle',
      'onPress',
      'onPressDown',
      'onPressUp',
      'ref',
      'accessibilityLabel',
    ],
  );

  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const loading = () => Boolean(own.loading || rest.busy);
  const spinnerVisible = useDelayedLoading(loading);

  const recipe = () =>
    resolveButtonRecipe(theme(), {
      emphasis: own.emphasis ?? 'default',
      tone: own.tone ?? 'neutral',
      size: own.size ?? 'md',
      surface: own.surface ?? 'panel',
      backdrop: own.backdrop,
      disabled: Boolean(rest.disabled),
      loading: loading(),
      selected: Boolean(rest.selected),
      fill: own.fill,
    });

  const animated = () =>
    !theme().terminal && !theme().reducedMotion && recipe().emphasis !== 'bare';
  const resolvedScale = (): ButtonPressScale => own.pressScale ?? recipe().pressScale;

  const colorTracks = (ms: number) => {
    const easeOut = theme().motion.easeOut;
    return `colors ${ms}ms ${easeOut}, opacity ${ms}ms ${easeOut}`;
  };

  const restTransition = () => {
    const m = theme().motion;
    const scale = pressScaleValue(resolvedScale(), theme());
    return scale === null
      ? colorTracks(m.hoverOut)
      : `${colorTracks(m.hoverOut)}, transform ${m.release}ms ${m.ease}`;
  };

  const hoverTransition = () => {
    const m = theme().motion;
    const scale = pressScaleValue(resolvedScale(), theme());
    return scale === null
      ? colorTracks(m.hoverIn)
      : `${colorTracks(m.hoverIn)}, transform ${m.release}ms ${m.ease}`;
  };

  const activeTransition = () => {
    const m = theme().motion;
    const scale = pressScaleValue(resolvedScale(), theme());
    return scale === null
      ? colorTracks(m.press)
      : `${colorTracks(m.press)}, transform ${m.press}ms ${m.ease}`;
  };

  const baseStyle = (): ViewStyle => {
    const t = theme();
    const r = recipe();
    const touchMin =
      shared.isTouchIdiom() && !t.terminal && r.emphasis !== 'bare' ? 36 : r.minHeight;
    return {
      position: 'relative',
      flexDirection: 'row',
      alignItems: 'center',
      justifyContent: own.fullWidth ? 'flex-start' : 'center',
      flexShrink: 0,
      ...(own.fullWidth ? { width: '100%' } : {}),
      ...(r.emphasis === 'bare'
        ? {}
        : {
            minHeight: touchMin,
            paddingHorizontal: r.paddingHorizontal,
            paddingVertical: r.paddingVertical,
            borderRadius: r.borderRadius,
          }),
      ...(r.backgroundColor ? { backgroundColor: r.backgroundColor } : {}),
      ...(r.borderWidth > 0 && r.borderColor
        ? { borderWidth: r.borderWidth, borderColor: r.borderColor }
        : {}),
      ...(r.boxShadow ? { boxShadow: r.boxShadow } : {}),
      ...(loading() && !t.terminal ? { cursor: 'progress' as const } : {}),
      ...(animated() ? { transition: restTransition() } : {}),
    };
  };

  const resolvedHover = () => {
    if (loading()) return undefined;
    const r = recipe();
    const base =
      own.hoverStyle !== undefined
        ? own.hoverStyle
        : r.hoverBackgroundColor
          ? { backgroundColor: r.hoverBackgroundColor }
          : undefined;
    if (!animated()) return base;
    return base === undefined
      ? { transition: hoverTransition() }
      : [{ transition: hoverTransition() }, base];
  };

  const resolvedActive = () => {
    if (loading()) return undefined;
    const r = recipe();
    const base =
      own.activeStyle !== undefined
        ? own.activeStyle
        : r.pressBackgroundColor
          ? { backgroundColor: r.pressBackgroundColor }
          : undefined;
    const scale = pressScaleValue(resolvedScale(), theme());
    const pressMotion: ViewStyle | undefined = theme().terminal
      ? undefined
      : {
          ...(animated() ? { transition: activeTransition() } : {}),
          ...(scale !== null ? { scale } : {}),
        };
    if (!pressMotion || Object.keys(pressMotion).length === 0) return base;
    return base === undefined ? pressMotion : [pressMotion, base];
  };

  const defaultFocusStyle = (): ViewStyle => {
    const t = theme();
    const r = recipe();
    if (t.terminal) {
      return { backgroundColor: r.terminalFocusBackgroundColor };
    }
    return {
      outlineWidth: 2,
      outlineStyle: 'solid',
      outlineColor: r.focusRingColor,
      outlineOffset: r.emphasis === 'primary' ? 2 : 0,
    };
  };

  const hasExplicitFocus = () =>
    props.focusStyle !== undefined || own.focusVisibleStyle !== undefined;

  const swapTransition = (): ViewStyle =>
    theme().terminal || theme().reducedMotion
      ? {}
      : {
          transition: `opacity ${LOADING_SWAP_MS}ms ${theme().motion.easeSwap}, transform ${LOADING_SWAP_MS}ms ${theme().motion.easeSwap}`,
        };

  const presenceTransition = (): ViewStyle => {
    const t = theme();
    if (t.terminal || t.reducedMotion) return {};
    return {
      transition: `opacity ${t.motion.indicatorIn}ms ${t.motion.easeSwap}, transform ${t.motion.indicatorIn}ms ${t.motion.easeSwap}`,
    };
  };

  const resolvedTooltip = () =>
    typeof own.tooltip === 'string' ? (
      <Tooltip content={own.tooltip} placement={own.tooltipPlacement} />
    ) : (
      own.tooltip
    );

  const assignRef = (node: ViewRef) => {
    if (typeof own.ref === 'function') own.ref(node);
    if (own.autoFocus) node.focus();
  };

  const labelFontSize = () => theme().typography.fontSizes.secondary;

  return (
    <BaseButton
      {...rest}
      ref={assignRef}
      busy={loading()}
      accessibilityLabel={own.accessibilityLabel ?? own.label}
      tooltip={resolvedTooltip()}
      onPressDown={
        own.onPressDown
          ? () => {
              if (!loading()) own.onPressDown?.();
            }
          : undefined
      }
      onPressUp={
        own.onPressUp
          ? () => {
              if (!loading()) own.onPressUp?.();
            }
          : undefined
      }
      onPress={
        own.onPress
          ? () => {
              if (!loading()) own.onPress?.();
            }
          : undefined
      }
      style={[baseStyle(), own.style]}
      hoverStyle={resolvedHover()}
      activeStyle={resolvedActive()}
      focusVisibleStyle={hasExplicitFocus() ? own.focusVisibleStyle : defaultFocusStyle()}
      disabledStyle={own.disabledStyle ?? (theme().terminal ? undefined : { opacity: 0.45 })}
    >
      {own.children !== undefined ? (
        spinnerVisible() ? (
          <View
            style={{
              opacity: 0,
              scale: !theme().reducedMotion && !theme().terminal ? 0.6 : 1,
              ...swapTransition(),
            }}
          >
            {own.children}
          </View>
        ) : (
          own.children
        )
      ) : (
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: own.fullWidth ? 'flex-start' : 'center',
            gap: 6,
            flexShrink: 1,
            minWidth: 0,
            ...(own.fullWidth ? { flexGrow: 1, width: '100%' } : {}),
            opacity: spinnerVisible() ? 0 : 1,
            scale: spinnerVisible() && !theme().reducedMotion && !theme().terminal ? 0.6 : 1,
            ...swapTransition(),
          }}
        >
          <If when={Boolean(own.icon)}>
            <UiIcon
              name={own.icon!}
              size={recipe().size === 'sm' ? 13 : 14}
              color={() => recipe().iconColor}
            />
          </If>
          <If when={own.label !== undefined}>
            <Text
              style={{
                fontSize: labelFontSize(),
                lineHeight: proportionalLineHeight(labelFontSize(), theme().terminal),
                fontWeight: recipe().fontWeight,
                color: recipe().foregroundColor,
                flexShrink: 1,
                minWidth: 0,
                ...own.textStyle,
              }}
            >
              {own.label}
            </Text>
          </If>
          <If when={Boolean(own.trailingIcon)}>
            <UiIcon
              name={own.trailingIcon!}
              size={recipe().size === 'sm' ? 12 : 14}
              color={() => recipe().iconColor}
            />
          </If>
        </View>
      )}
      <Presence
        when={spinnerVisible()}
        accessibilityElementsHidden
        startingStyle={
          theme().terminal || theme().reducedMotion ? undefined : { opacity: 0, scale: 0.6 }
        }
        endingStyle={
          theme().terminal || theme().reducedMotion
            ? undefined
            : {
                opacity: 0,
                scale: 0.6,
                transition: `opacity ${theme().motion.indicatorOut}ms ${theme().motion.easeSwap}, transform ${theme().motion.indicatorOut}ms ${theme().motion.easeSwap}`,
              }
        }
        style={{
          position: 'absolute',
          top: 0,
          right: 0,
          bottom: 0,
          left: 0,
          alignItems: 'center',
          justifyContent: 'center',
          pointerEvents: 'none',
          ...presenceTransition(),
        }}
      >
        <If
          when={!theme().terminal}
          else={
            <Text
              style={{
                color: recipe().foregroundColor,
                lineHeight: proportionalLineHeight(labelFontSize(), true),
              }}
            >
              ◌
            </Text>
          }
        >
          <View
            style={{
              width: 14,
              height: 14,
              alignItems: 'center',
              justifyContent: 'center',
              animationName: theme().reducedMotion ? 'none' : 'spin',
              animationDuration: theme().motion.spin,
              animationTimingFunction: 'linear',
              animationIterationCount: 'infinite',
              animationFrameRate: 30,
            }}
          >
            <UiIcon name="loader" size={14} color={() => recipe().foregroundColor} />
          </View>
        </If>
      </Presence>
    </BaseButton>
  );
}

export type IconButtonProps = Omit<
  ButtonProps,
  'label' | 'children' | 'icon' | 'trailingIcon' | 'textStyle' | 'tooltip'
> & {
  /** Required accessible name (also used as default tooltip unless `tooltip={false}`). */
  label: string;
  /** Host icon name resolved via `UiContext.ui.icon`. */
  icon: string;
  /** Optional custom icon element in place of host icon name. */
  iconElement?: JSX.Element;
  /** Icon size override in points. */
  iconSize?: number;
  /** Whether the icon uses filled style when selected. */
  filled?: boolean;
  /** Custom tooltip string/element, or `false` to suppress the default tooltip (e.g. open menu triggers). */
  tooltip?: string | JSX.Element | false;
};

/**
 * Square icon-only button sharing `Button`'s orthogonal `emphasis x tone` contract,
 * 300ms delayed loading, and accessible tooltip by default.
 */
export function IconButton(props: IconButtonProps): JSX.Element {
  const [own, rest] = split(props, [
    'label',
    'icon',
    'iconElement',
    'iconSize',
    'filled',
    'emphasis',
    'tone',
    'size',
    'surface',
    'tooltip',
    'style',
  ]);
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const emphasis = () => own.emphasis ?? 'quiet';
  const size = () => own.size ?? 'md';

  const boxSize = () => {
    if (shared.isTouchIdiom() && !theme().terminal) return 36;
    return size() === 'sm' ? 24 : 28;
  };

  const glyphSize = () => own.iconSize ?? (size() === 'sm' ? 14 : 16);

  const recipe = () =>
    resolveButtonRecipe(theme(), {
      emphasis: emphasis(),
      tone: own.tone ?? 'neutral',
      size: size(),
      surface: own.surface ?? 'panel',
      disabled: Boolean(rest.disabled),
      loading: Boolean(rest.loading || rest.busy),
      selected: Boolean(rest.selected),
      iconOnly: true,
    });

  return (
    <Button
      {...rest}
      emphasis={emphasis()}
      tone={own.tone ?? 'neutral'}
      size={size()}
      surface={own.surface ?? 'panel'}
      pressScale={rest.pressScale ?? 'icon'}
      accessibilityLabel={rest.accessibilityLabel ?? own.label}
      tooltip={own.tooltip === false ? undefined : (own.tooltip ?? own.label)}
      style={[
        {
          width: boxSize(),
          minHeight: boxSize(),
          height: boxSize(),
          paddingHorizontal: 0,
          paddingVertical: 0,
        },
        own.style,
      ]}
    >
      {own.iconElement ?? (
        <UiIcon
          name={own.icon}
          size={glyphSize()}
          filled={own.filled ?? Boolean(rest.selected)}
          color={() => recipe().iconColor}
        />
      )}
    </Button>
  );
}
