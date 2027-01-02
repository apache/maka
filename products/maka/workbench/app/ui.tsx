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

import { context, Text, View } from 'nsh';
import type { JSX, ViewRef, ViewStyle } from 'nsh';
import { Button as BaseButton, Presence, Tooltip } from 'nsh/base';
import {
  colorScheme,
  effect,
  platform,
  reduceMotion,
  signal,
  split,
  untracked,
  windowSize,
} from 'nsh';
import { Icon } from './Icon';
import {
  actionPressColorOf,
  alphaHex,
  DEFAULT_PALETTE_DARK,
  DEFAULT_PALETTE_LIGHT,
  FONT_SIZES,
  FONT_WEIGHTS,
  layeredColor,
  MOTION_TOKENS,
  resolveElevationShadow,
  stateOverlayAlpha,
  type StateOverlay,
} from '@maka-agent/ui/tokens';
import { SearchClearButton, useDelayedLoading } from '@maka-agent/ui';
import { IconSwap } from './Disclosure';
import { appearance } from './appearance';
import {
  darkBackground,
  lookChoice,
  lookElevation,
  lookRadius,
  lookShadow,
  lookTokens,
  mix,
  PILL,
  presetLooks,
  sameLookColors,
  shapeValue,
  type Look,
  type LookTokens,
} from './look';

/** A text wraps only within a width it is held to; the narrowest window is 640. */
const TOOLTIP_MAX_WIDTH = 280;

/** NSH's tooltip bubble in Maka's colors. */
const tooltipStyle = () => ({
  borderRadius: radius(6),
  paddingHorizontal: 8,
  paddingVertical: 4,
  backgroundColor: C.floating,
  borderWidth: lineWidth(),
  borderColor: C.line,
  maxWidth: TOOLTIP_MAX_WIDTH,
});
const tooltipTextStyle = () => ({
  fontSize: fontSizes.small,
  lineHeight: 16,
  color: C.text,
  numberOfLines: 4,
});

type TooltipPlacement = 'top' | 'bottom' | 'left' | 'right';

function textTooltip(text: () => string | undefined, placement?: TooltipPlacement): JSX.Element {
  return (
    <Tooltip
      disabled={!text()}
      placement={placement}
      {...tooltipMotionProps(placement)}
      style={tooltipStyle()}
    >
      <Text style={tooltipTextStyle()}>{text()}</Text>
    </Tooltip>
  );
}

// The default look: cool, nearly colorless neutrals, ink for the one action a view asks for,
// and the logo's blue only where something is focused, selected or a link.
// The canvas has three layers and the content is the extreme one: the panel is the window's lightest
// surface in light and its darkest in dark; the sidebar sits one step toward the middle (about 2%
// ink in light, 4% white in dark), and sheets, menus and fills step from the panel.
const DARK = DEFAULT_PALETTE_DARK;
const LIGHT = DEFAULT_PALETTE_LIGHT;
/** Whether `look` (null for the default palette) is dark: the window's appearance in effect
 * (`setColorScheme`), or with a look, whether its background is; terminals keep the dark
 * colors. */
const darkLook = (look: Look | null) => {
  if (platform.idiom === 'terminal') return true;
  const dark = colorScheme() !== 'light';
  return look ? darkBackground(look.cssVars[dark ? 'dark' : 'light'].background) : dark;
};
/** Whether the interface is dark. */
const isDark = () => darkLook(appearance.look());
/** The shape of `look` (null for the default look) in the appearance in effect, or the one
 * `dark` names; terminals keep their own. */
function lookShape(look: () => Look | null, dark?: boolean) {
  const shaped = () => (platform.idiom === 'terminal' ? null : look());
  const shadowOf = (scale: number) => {
    const value = shaped();
    return value ? lookShadow(value, dark ?? colorScheme() !== 'light', scale) : null;
  };
  return {
    /** A corner of radius `n` in the default look, as this look draws it. */
    radius: (n: number) => {
      const value = shaped();
      return value ? lookRadius(value, n) : lookRadius(presetLooks.default, n);
    },
    /** The width of the line around a control, a field or a card. */
    lineWidth: () => {
      const value = shaped();
      return value ? shapeValue(value, 'border-width') : 1;
    },
    /** Space added between the letters of a conversation's text. */
    letterSpacing: () => {
      const value = shaped();
      return value ? shapeValue(value, 'letter-spacing') : 0;
    },
    /** The shadow under a card, a message or the composer: a style to spread, empty for none. */
    raisedShadow: () => {
      const shadow = shadowOf(1);
      return shadow ? { boxShadow: shadow } : {};
    },
    /** The shadow under a control (a button, a field, a switch): the raised one at half its offset
     * and blur, so a small control keeps its shape. */
    controlShadow: () => {
      const shadow = shadowOf(0.5);
      return shadow ? { boxShadow: shadow } : {};
    },
  };
}
/** The shape of the look in effect. */
const activeLookShape = lookShape(() => appearance.look());
const { letterSpacing, controlShadow } = activeLookShape;
const { raisedShadow } = activeLookShape;
export const { radius, lineWidth } = activeLookShape;
type Tone = keyof typeof DARK;
// The desktop window's regions. The sidebar (`chrome`) and the content `panel` are the canvas; the
// panel is framed by a line. On the panel, a container (a message, a tool's card, the composer's
// field) is a `sheet`: the panel's fill in light, a step above it in dark, set apart by `lineSoft`.
// `card` and `cardRaised` are fills for small inline things (inline code, a track, a badge), never
// for hover: states are layers of ink (`stateLayer`). What floats (`floating`) is a sheet with a
// level-2 shadow. Terminals keep the light steps.
const REGIONS = {
  chrome: ['sidebar', 'sidebar'],
  panel: ['background', 'background'],
  sheet: ['background', 'surface'],
  card: ['surface', 'raised'],
  cardRaised: ['raised', 'pressed'],
  floating: ['background', 'surface'],
  floatingRaised: ['raised', 'pressed'],
} satisfies Record<string, [Tone, Tone]>;
type Colors = Record<Tone | keyof typeof REGIONS, string>;
/** The colors of `look` (null for the default palette) in the appearance in effect, or the one
 * `appearanceDark` names, read anew each time one is. */
function lookColors(look: () => Look | null, appearanceDark?: boolean): Colors {
  // The look's tokens and whether its background is dark, made once per look and appearance;
  // null for the default palette and in terminals.
  let made: { look: Look; dark: boolean; tokens: LookTokens; darkBackground: boolean } | null =
    null;
  const current = () => {
    if (platform.idiom === 'terminal') return null;
    const value = look();
    if (!value || (value.base === 'default' && sameLookColors(value, presetLooks.default)))
      return null;
    const dark = appearanceDark ?? colorScheme() !== 'light';
    if (made?.look !== value || made.dark !== dark) {
      const picked = value.cssVars[dark ? 'dark' : 'light'];
      made = {
        look: value,
        dark,
        tokens: lookTokens(picked, value),
        darkBackground: darkBackground(picked.background),
      };
    }
    return made;
  };
  // `darkLook` of the look, from what is made.
  const lookIsDark = () =>
    platform.idiom === 'terminal' ||
    (current()?.darkBackground ?? appearanceDark ?? colorScheme() !== 'light');
  const colors: Colors = Object.defineProperties({} as Colors, {
    ...Object.fromEntries(
      Object.keys(DARK).map((key) => [
        key,
        {
          enumerable: true,
          get: () =>
            current()?.tokens[key as keyof LookTokens] ??
            (lookIsDark() ? DARK : LIGHT)[key as Tone],
        },
      ]),
    ),
    ...Object.fromEntries(
      Object.entries(REGIONS).map(([key, [light, dark]]) => [
        key,
        {
          enumerable: true,
          get: () => colors[platform.idiom !== 'terminal' && lookIsDark() ? dark : light],
        },
      ]),
    ),
  });
  return colors;
}
/** The interface's colors, in the appearance and palette in effect: read them where they are drawn. */
export const C = lookColors(() => appearance.look());

/** The type scale: every text size the desktop draws. Badges and counters use `micro`, captions
 * and metadata `caption`/`small`, secondary rows `secondary`, reading text `body`, a pane's or
 * card's title `title`, a page heading `heading`, and the one greeting a view may lead with
 * `display`. */
export const fontSizes = FONT_SIZES;
export const fontWeights = FONT_WEIGHTS;
/** A section header in a list or rail (`Projects`, `Pinned`): small, medium and muted, a label
 * the rows under it outrank. */
/**
 * Semantic motion tokens aligned by usage with `transitions-ds/_tokens.css`.
 * Components read these by intent rather than picking raw millisecond literals.
 */
const motion = MOTION_TOKENS;

function tooltipOrigin(placement: TooltipPlacement): string {
  if (placement === 'bottom') return 'origin-top';
  if (placement === 'left') return 'origin-right';
  if (placement === 'right') return 'origin-left';
  return 'origin-bottom';
}

/**
 * Shared Tooltip motion props: 80ms delay, 150ms scale(0.98) ease-out enter, instant 0ms exit.
 */
function tooltipMotionProps(placement: TooltipPlacement = 'top'): {
  delay?: number;
  class?: string;
  startingClass?: string;
} {
  if (platform.idiom === 'terminal') return {};
  return {
    delay: motion.tooltipDelay,
    class: `${tooltipOrigin(placement)} transition-[opacity,transform] duration-${motion.tooltipEnter} ease-out`,
    startingClass: `opacity-0 scale-[${motion.scaleTooltip}]`,
  };
}

/** Subtle state transition for desktop interactive surfaces; disabled on terminal. */
const interactiveTransition = () =>
  platform.idiom === 'terminal'
    ? {}
    : {
        transition: `colors ${motion.hoverOut}ms ${motion.easeOut}, opacity ${motion.hoverOut}ms ${motion.easeOut}`,
      };

// Cells have a fixed 16-point row; native pixels retain the prose leading.
export const bodyTextStyle = {
  fontSize: fontSizes.body,
  lineHeight: platform.idiom === 'terminal' ? 16 : 24,
};
/** True on touch-primary idioms (phone / pad) where hover is absent and <16px inputs auto-zoom on iOS Safari. */
const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
export const captionTextStyle = {
  fontSize: fontSizes.secondary,
  lineHeight: platform.idiom === 'terminal' ? 16 : 20,
};
export const codeTextStyle = {
  fontFamily: 'monospace',
  fontSize: fontSizes.secondary,
  lineHeight: platform.idiom === 'terminal' ? 16 : 20,
};
export const compact = () => windowSize().height < 480;
const controlStyle = () =>
  ({
    minHeight: isTouchIdiom() ? 36 : 32,
    paddingHorizontal: 10,
    paddingVertical: platform.idiom === 'terminal' ? 8 : 6,
    borderRadius: platform.idiom === 'terminal' ? radius(8) : radius(PILL),
    justifyContent: 'center',
  }) as const;
// State layers. Hover, press, selection and keyboard focus lay the ink over whatever the element
// rests on, so a state reads alike on the sidebar, the panel, a sheet or a menu and no surface needs
// a hover fill of its own. Dark layers are a little stronger so they look equal. A transparent
// element takes `stateLayer(state)` as its fill; one with a fill of its own takes
// `layered(fill, state)`. A hover also raises the label one text level where it was muted.
// Terminals keep their solid steps.
const TERMINAL_STATE = {
  quiet: 'raised',
  hover: 'raised',
  selected: 'raised',
  press: 'pressed',
} as const;
type State = StateOverlay;
const highContrast = () => {
  const value = platform.idiom === 'terminal' ? null : appearance.look();
  return !!value && lookChoice(value, 'contrast') === 'high';
};
const stateAlphaOf = stateOverlayAlpha;
const stateAlpha = (state: State) => stateOverlayAlpha(state, isDark(), highContrast());
/** The ink at `alpha`: a line, a layer or a ring that reads alike on any surface. */
const ink = (alpha: number) => `${C.text}${alphaHex(alpha)}`;
/** The `state` layer as a fill, for an element that is transparent at rest. */
const stateLayer = (state: State) =>
  platform.idiom === 'terminal' ? C[TERMINAL_STATE[state]] : ink(stateAlpha(state));
/** `fill` with the `state` layer laid over it, for an element with a fill of its own. */
export const layered = (fill: string, state: State) =>
  platform.idiom === 'terminal'
    ? C[TERMINAL_STATE[state]]
    : layeredColor(fill, C.text, state, isDark(), highContrast());
/** The ring keyboard focus draws: the accent at 55%, so it marks without shouting; solid in high
 * contrast. */
const focusRingColor = () => `${C.accent.slice(0, 7)}${highContrast() ? 'ff' : '8c'}`;
const controlHoverStyle = () => ({ backgroundColor: stateLayer('hover') });
const controlFocusStyle = () => ({
  backgroundColor: stateLayer('hover'),
  borderColor: C.accent,
});
/** Focus for a control that rests on a card: the same layer, which reads on any fill. */
const cardFocusStyle = controlFocusStyle;
const controlDisabledStyle =
  platform.idiom === 'terminal' ? { backgroundColor: C.background } : { opacity: 0.5 };
// Focus styles apply to keyboard focus only, so a ring keeps it apart from hover.
const quietFocusStyle = () =>
  platform.idiom === 'terminal'
    ? { backgroundColor: C.raised }
    : {
        outlineStyle: 'solid' as const,
        outlineWidth: 2,
        outlineColor: focusRingColor(),
        outlineOffset: -2,
      };
const quietHoverStyle = () => ({ backgroundColor: stateLayer('hover') });
/** Keyboard focus on an `action` button: a ring outside it in the accent, the fill and its label
 * unchanged, so focus reads apart from hover and never costs the label contrast. */
const actionFocusStyle = () =>
  platform.idiom === 'terminal'
    ? { backgroundColor: C.actionHover }
    : {
        outlineStyle: 'solid' as const,
        outlineWidth: 2,
        outlineColor: focusRingColor(),
        outlineOffset: 2,
      };
// Elevation. A lifted surface is drawn the same way at every level: a 1-point highlight along its
// top edge, a ring of ink in place of a border where it has none, and two shadows, a large soft one
// pulled in at its edges and a small contact one. Dark shadows are several times stronger, since
// they fall on a dark panel. Level 0 is flat (the panel, a tool's card, a summary): its line alone
// sets it apart. Level 1 lifts a raised control or a message, level 2 what floats, level 3 a
// modal dialog. A look with its own shadow keeps it; a flat look lifts nothing to level 1 and
// draws no highlight, and what floats keeps the shadows alone.
/** The elevation of `look` (null for the default look) in the appearance in effect, or the one
 * `dark` names; terminals draw none. */
function lookDepth(look: () => Look | null, dark?: boolean) {
  const colors = lookColors(look, dark);
  const { controlShadow } = lookShape(look, dark);
  const terminal = platform.idiom === 'terminal';
  const elevation = () => lookElevation(look());
  const darkInk = () => darkBackground(colors.background);
  const appearanceDark = () => dark ?? colorScheme() !== 'light';
  const lit = () => elevation() === 'lifted';
  const inked = (alpha: number) => `${colors.text}${alphaHex(alpha)}`;
  const shadow = (level: 1 | 2 | 3, allowTerminal = false) =>
    resolveElevationShadow(
      level,
      terminal ? null : look(),
      colors,
      appearanceDark(),
      allowTerminal ? false : terminal,
    );
  return {
    /** Level 2, the one shadow under what floats (menus, popovers, a floating composer). */
    floatingElevation: () => shadow(2, true) ?? '',
    /** Level 1: a look's own raised shadow, else the lift; none for a flat look. */
    sheetElevation: () => {
      const boxShadow = shadow(1);
      return boxShadow ? { boxShadow } : {};
    },
    /** A raised control on the sidebar (New conversation): the sheet's fill, an ink ring and a
     * small level-1 lift, a pill a step out of the canvas. A flat look keeps the ring alone, a
     * look with its own shadow draws it under the ring. */
    raisedControlStyle: () => {
      if (terminal) return { backgroundColor: colors.raised };
      const value = look();
      const high = !!value && lookChoice(value, 'contrast') === 'high';
      const ring = `inset 0 0 0 1px ${high ? colors.line : inked(0.07)}`;
      const own = controlShadow();
      const boxShadow =
        'boxShadow' in own
          ? `${ring}, ${own.boxShadow}`
          : lit()
            ? darkInk()
              ? `inset 0 1px 0 ${colors.highlight}, ${ring}, 0 1px 2px #0000004d`
              : `${ring}, 0 1px 2px ${inked(0.06)}`
            : ring;
      return { backgroundColor: colors.sheet, boxShadow };
    },
    /** The highlight along a field's top edge, null where the look draws none. */
    fieldHighlight: () => (terminal || !lit() ? null : darkInk() ? '#ffffff0d' : colors.highlight),
  };
}
const depth = lookDepth(() => appearance.look());
const { sheetElevation, fieldHighlight, raisedControlStyle } = depth;
/** A container resting on the content panel: a tool's card, a summary, a settings group. Level 0:
 * the sheet's fill and a `lineSoft` line; `lifted` raises it to level 1, as a message is. Fills are
 * kept for state. */
const COMPOSER_TRAY_INSET = 4;
export const composerTrayStyle = (corner: number, hasShelf = true) =>
  platform.idiom === 'terminal' || !hasShelf
    ? {}
    : {
        backgroundColor: C.chrome,
        borderWidth: lineWidth(),
        borderColor: C.lineSoft,
        borderRadius: radius(corner) + COMPOSER_TRAY_INSET,
        padding: COMPOSER_TRAY_INSET - lineWidth(),
        ...sheetElevation(),
      };
export const composerFieldStyle = (focused = false, standalone = false) => ({
  backgroundColor: C.sheet,
  ...(lineWidth() > 1 || highContrast()
    ? {
        borderWidth: standalone ? lineWidth() : 1,
        borderColor: focused ? focusRingColor() : standalone ? C.lineSoft : 'transparent',
      }
    : { borderWidth: lineWidth(), borderColor: focused ? focusRingColor() : C.lineSoft }),
  ...(standalone
    ? sheetElevation()
    : (() => {
        const highlight = fieldHighlight();
        return highlight ? { boxShadow: `inset 0 1px 0 ${highlight}` } : {};
      })()),
});
/** The surface every menu, select, context menu and popover shares. Its inset
 * keeps its rows' radius (8) concentric with its own (12). */
const quietActiveStyle = () => ({ backgroundColor: stateLayer('press') });
/** Hover/press layers for a button that owns its own solid fill. */
const filledHoverStyle = (fill: string) => ({ backgroundColor: layered(fill, 'hover') });
const filledActiveStyle = (fill: string) => ({ backgroundColor: layered(fill, 'press') });
/** `action` pressed: one step further toward `onAction` than `actionHover`. */
const actionPressColor = () =>
  platform.idiom === 'terminal'
    ? C.pressed
    : actionPressColorOf(C.actionHover, C.onAction, isDark());
const actionHoverStyle = () => ({ backgroundColor: C.actionHover });
const actionActiveStyle = () => ({ backgroundColor: actionPressColor() });

/**
 * Shared desktop hover/focus reveal classes for message action bars.
 * Always visible on terminal, touch idioms, or while an inline menu/popover is open;
 * animates opacity over 200ms on desktop unless Reduce Motion is enabled.
 */
type ButtonSurface = 'quiet' | 'subtle' | 'filled' | 'action' | 'bare';
type ButtonPressScale = 'default' | 'icon' | 'none';

type BaseButtonProps = Parameters<typeof BaseButton>[0];
type ButtonForwardProps = Omit<BaseButtonProps, 'hoverStyle' | 'activeStyle'>;

type ButtonProps = ButtonForwardProps & {
  /**
   * Visual feedback surface (default `'quiet'`).
   * - `'quiet'`: transparent at rest, `stateLayer('hover' | 'press')`.
   * - `'subtle'`: sidebar/navigation rows, `stateLayer('quiet' | 'press')`.
   * - `'filled'`: solid fill (`fill`, default `C.cardRaised`), `layered(fill, 'hover' | 'press')`.
   * - `'action'`: primary action fill (`C.actionHover` / `actionPressColor()`).
   * - `'bare'`: opt-out for image/diagram/swatch targets; keeps focus-visible & disabled states.
   */
  surface?: ButtonSurface;
  /** Base fill color used with `surface="filled"` (defaults to `C.cardRaised`). */
  fill?: string;
  /**
   * Active press micro-scale (Rule 4: large row/card buttons stay `'none'`, changing fill only).
   * Defaults to `'default'` (0.97) for `surface="action"`, `'none'` otherwise.
   */
  pressScale?: ButtonPressScale;
} & (
    | { hoverStyle?: undefined; activeStyle?: undefined }
    | { hoverStyle: BaseButtonProps['hoverStyle']; activeStyle: BaseButtonProps['activeStyle'] }
  );

function buttonScaleFactor(scale: ButtonPressScale): number | null {
  if (scale === 'icon') return motion.pressScaleIcon;
  if (scale === 'default') return motion.pressScale;
  return null;
}

/**
 * Maka's unified button primitive over `nsh/base` `Button`.
 * Supplies hover (120ms in / 200ms out), active (80ms press / 150ms release),
 * focus, and disabled feedback by default; custom hover/active styles must be paired.
 */
export function Button(props: ButtonProps) {
  const [own, rest] = split(
    props as BaseButtonProps & {
      surface?: ButtonSurface;
      fill?: string;
      pressScale?: ButtonPressScale;
    },
    [
      'surface',
      'fill',
      'pressScale',
      'style',
      'hoverStyle',
      'activeStyle',
      'focusVisibleStyle',
      'disabledStyle',
      'children',
    ],
  );
  const surface = () => own.surface ?? 'quiet';
  const busy = () => Boolean(rest.busy);
  const resolvedScale = (): ButtonPressScale =>
    busy() ? 'none' : (own.pressScale ?? (surface() === 'action' ? 'default' : 'none'));
  const scaleFactor = () => buttonScaleFactor(resolvedScale());
  const animated = () => platform.idiom !== 'terminal' && surface() !== 'bare';
  const colorTracks = (ms: number) =>
    `colors ${ms}ms ${motion.easeOut}, opacity ${ms}ms ${motion.easeOut}`;
  const restTransition = () => {
    const scale = scaleFactor();
    return scale === null
      ? colorTracks(motion.hoverOut)
      : `${colorTracks(motion.hoverOut)}, transform ${motion.release}ms ${motion.ease}`;
  };
  const hoverTransition = () => {
    const scale = scaleFactor();
    return scale === null
      ? colorTracks(motion.hoverIn)
      : `${colorTracks(motion.hoverIn)}, transform ${motion.release}ms ${motion.ease}`;
  };
  const activeTransition = () => {
    const scale = scaleFactor();
    return scale === null
      ? colorTracks(motion.press)
      : `${colorTracks(motion.press)}, transform ${motion.press}ms ${motion.ease}`;
  };
  const defaultHover = () => {
    switch (surface()) {
      case 'bare':
        return undefined;
      case 'subtle':
        return { backgroundColor: stateLayer('quiet') };
      case 'filled':
        return filledHoverStyle(own.fill ?? C.cardRaised);
      case 'action':
        return actionHoverStyle();
      case 'quiet':
        return quietHoverStyle();
    }
  };
  const defaultActive = () => {
    switch (surface()) {
      case 'bare':
        return undefined;
      case 'subtle':
      case 'quiet':
        return quietActiveStyle();
      case 'filled':
        return filledActiveStyle(own.fill ?? C.cardRaised);
      case 'action':
        return actionActiveStyle();
    }
  };
  const resolvedStyle = () =>
    animated() ? [{ transition: restTransition() }, own.style] : own.style;
  const resolvedHover = () => {
    if (busy()) return undefined;
    const base = 'hoverStyle' in props ? own.hoverStyle : defaultHover();
    if (!animated()) return base;
    return base === undefined
      ? { transition: hoverTransition() }
      : [{ transition: hoverTransition() }, base];
  };
  const resolvedActive = () => {
    if (busy()) return undefined;
    const base = 'activeStyle' in props ? own.activeStyle : defaultActive();
    const scale = scaleFactor();
    const pressMotion: ViewStyle | undefined =
      platform.idiom === 'terminal'
        ? undefined
        : {
            ...(animated() ? { transition: activeTransition() } : {}),
            ...(scale !== null && !reduceMotion() ? { scale } : {}),
          };
    if (pressMotion === undefined || Object.keys(pressMotion).length === 0) return base;
    return base === undefined ? pressMotion : [pressMotion, base];
  };
  const hasExplicitFocus = () =>
    props.focusStyle !== undefined || own.focusVisibleStyle !== undefined;
  return (
    <BaseButton
      {...rest}
      style={resolvedStyle()}
      hoverStyle={resolvedHover()}
      activeStyle={resolvedActive()}
      focusVisibleStyle={
        hasExplicitFocus()
          ? own.focusVisibleStyle
          : surface() === 'action'
            ? actionFocusStyle()
            : quietFocusStyle()
      }
      disabledStyle={own.disabledStyle ?? controlDisabledStyle}
    >
      {own.children}
    </BaseButton>
  );
}

/**
 * Delays showing a loading indicator by `delay` (default `motion.feedbackDelay`, 300ms) so fast
 * tasks never flash a 1-frame spinner, and once shown holds it for at least `minHold`
 * (default `motion.feedbackMin`, 500ms).
 */
export { useDelayedLoading };

const LOADING_SWAP_MS = 200;

/** A command button in a dialog footer, section header, row, or toolbar. */
export function ActionButton(props: {
  ref?: (node: ViewRef) => void;
  label: string;
  accessibilityLabel?: string;
  onPressDown?: () => void;
  onPressUp?: () => void;
  onPress(): void;
  disabled?: boolean;
  /** Async work in flight: locks button width and shows a spinner after 300ms (min-hold 500ms). */
  loading?: boolean;
  selected?: boolean;
  tone?: 'primary' | 'default' | 'quiet' | 'danger';
  icon?: Parameters<typeof Icon>[0]['name'];
  /** Shows only the icon; the label still names the button. */
  iconOnly?: boolean;
  /** Optional base fill for `tone="default"` so hover/active layers match an overridden background. */
  fill?: string;
  tooltip?: JSX.Element;
  autoFocus?: boolean;
  style?: ViewStyle;
}) {
  const terminal = platform.idiom === 'terminal';
  const primary = () => props.tone === 'primary';
  const primaryFill = () => primary() && !(terminal && props.disabled);
  const terminalDisabled = () => terminal && Boolean(props.disabled);
  const quiet = () => props.tone === 'quiet';
  const segment = () => !terminal && Boolean(props.selected) && !primary() && !quiet();
  const spinnerVisible = useDelayedLoading(() => Boolean(props.loading));
  const fg = () =>
    primaryFill()
      ? C.onAction
      : terminalDisabled()
        ? C.muted
        : props.tone === 'danger'
          ? C.danger
          : quiet()
            ? C.secondary
            : C.text;
  const swapTransition = () =>
    terminal
      ? {}
      : {
          transition: `opacity ${LOADING_SWAP_MS}ms ${motion.easeSwap}, transform ${LOADING_SWAP_MS}ms ${motion.easeSwap}`,
        };
  return (
    <Button
      ref={(node) => {
        props.ref?.(node);
        if (props.autoFocus) node.focus();
      }}
      surface={segment() ? 'bare' : primary() ? 'action' : quiet() ? 'quiet' : 'filled'}
      fill={props.fill}
      pressScale={segment() ? 'none' : props.iconOnly ? 'icon' : 'default'}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      tooltip={
        props.tooltip ??
        (props.iconOnly ? textTooltip(() => props.accessibilityLabel ?? props.label) : undefined)
      }
      disabled={props.disabled}
      busy={Boolean(props.loading)}
      selected={props.selected}
      onPressDown={
        props.onPressDown
          ? () => {
              if (!props.loading) props.onPressDown?.();
            }
          : undefined
      }
      onPressUp={
        props.onPressUp
          ? () => {
              if (!props.loading) props.onPressUp?.();
            }
          : undefined
      }
      onPress={() => {
        if (!props.loading) props.onPress();
      }}
      style={{
        ...controlStyle(),
        position: 'relative',
        minHeight: terminal ? controlStyle().minHeight : 28,
        paddingVertical: terminal ? controlStyle().paddingVertical : 4,
        paddingHorizontal: props.iconOnly ? 6 : quiet() ? 8 : 12,
        flexDirection: 'row',
        alignItems: 'center',
        justifyContent: 'center',
        flexShrink: 0,
        ...(props.loading && !terminal ? { cursor: 'progress' as const } : {}),
        backgroundColor: primaryFill()
          ? C.action
          : quiet()
            ? undefined
            : (props.fill ?? C.cardRaised),
        ...(primaryFill() ? controlShadow() : {}),
        // A segment's selected choice: the white key of a segmented control.
        ...(segment() ? raisedControlStyle() : {}),
        ...props.style,
      }}
      focusVisibleStyle={
        primary()
          ? actionFocusStyle()
          : terminal && !quiet()
            ? { backgroundColor: C.pressed }
            : quietFocusStyle()
      }
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'center',
          gap: 6,
          flexShrink: 1,
          minWidth: 0,
          opacity: spinnerVisible() ? 0 : 1,
          scale: spinnerVisible() && !reduceMotion() ? 0.6 : 1,
          ...swapTransition(),
        }}
      >
        <If when={props.icon}>
          <IconSwap
            name={props.icon!}
            color={
              primaryFill()
                ? C.onAction
                : terminalDisabled()
                  ? C.muted
                  : props.tone === 'danger'
                    ? C.danger
                    : C.secondary
            }
            size={14}
          />
        </If>
        <If when={!props.iconOnly}>
          <Text
            style={{
              ...captionTextStyle,
              flexShrink: 1,
              minWidth: 0,
              lineHeight: terminal ? 16 : 20,
              fontWeight: primary() ? fontWeights.medium : undefined,
              color: fg(),
            }}
          >
            {props.label}
          </Text>
        </If>
      </View>
      <Presence
        when={spinnerVisible()}
        accessibilityElementsHidden
        class={
          terminal
            ? 'absolute inset-0 items-center justify-center'
            : `absolute inset-0 items-center justify-center transition-[opacity,transform] duration-${motion.indicatorIn} ease-in-out`
        }
        startingClass={terminal ? undefined : 'opacity-0 scale-[0.6]'}
        endingClass={terminal ? undefined : `opacity-0 scale-[0.6] duration-${motion.indicatorOut}`}
        style={{ pointerEvents: 'none' }}
      >
        <If when={!terminal} else={<Text style={{ color: fg(), lineHeight: 16 }}>◌</Text>}>
          <View
            style={{
              width: 14,
              height: 14,
              animationName: 'spin',
              animationDuration: motion.spin,
              animationTimingFunction: 'linear',
              animationIterationCount: 'infinite',
              animationFrameRate: 30,
            }}
          >
            <Icon name="loader" size={14} color={fg()} />
          </View>
        </If>
      </Presence>
    </Button>
  );
}

export { SearchClearButton };

export { BakaNavigationProvider } from './bakaNavigation';
export {
  Header,
  SidebarTitleRow,
  SidebarToggle,
} from './WorkbenchHeader';
