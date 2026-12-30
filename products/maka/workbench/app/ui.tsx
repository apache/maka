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

import { tr, isRtlLayout } from './locale';
import { context, Overlay, Text, View } from 'nsh';
import type { JSX, OverlayProps, TextStyle, ViewRef, ViewStyle } from 'nsh';
import { Button as BaseButton, Menu, MenuItem, Presence, Tab, Tabs, Tooltip } from 'nsh/base';
import {
  cleanup,
  colorScheme,
  computed,
  createAnimatedValue,
  Easing,
  effect,
  keymap,
  LayoutAnimation,
  platform,
  reduceMotion,
  signal,
  split,
  untracked,
  windowSize,
} from 'nsh';
import type { ScopedSessionRef } from './scopedRoots';
import { BakaComputer, BakaTaskActions, BakaMemberStrip } from './BakaTaskHeader';
import type { BakaWorkbench } from './bakaWorkbench';
import { Icon } from './Icon';
import { CONTROL_RADIUS } from './sideCardLayout';
import {
  controlsLeft,
  headerShowsSidebarToggle,
  headerInsets,
  sidebarShortcut,
  stageShortcut,
  sidebarToggleSize,
  inlineTitleBar,
  PANEL_HEADER_HEIGHT,
  TITLE_BAR_HEIGHT,
  topChromeBar,
  windowDrag,
} from './chrome';
import { appearance } from './appearance';
import {
  contrast,
  controlWellRadius,
  darkBackground,
  defaultRuntimePalette,
  lookChoice,
  lookElevation,
  lookRadius,
  lookShadow,
  lookTokens,
  mix,
  PILL,
  sideMarkPalette,
  presetLooks,
  shapeValue,
  type Look,
  type LookTokens,
} from './look';

/** A text wraps only within a width it is held to; the narrowest window is 640. */
const TOOLTIP_MAX_WIDTH = 280;

/** NSH's tooltip bubble in Maka's colors: a line, or `richTooltipStyle` for more. */
export const tooltipStyle = () => ({
  borderRadius: radius(6),
  paddingHorizontal: 8,
  paddingVertical: 4,
  backgroundColor: C.floating,
  borderWidth: lineWidth(),
  borderColor: C.line,
  maxWidth: TOOLTIP_MAX_WIDTH,
});
export const richTooltipStyle = () => ({
  borderRadius: radius(8),
  padding: 10,
  gap: 8,
  backgroundColor: C.floating,
  borderWidth: lineWidth(),
  borderColor: C.line,
  maxWidth: TOOLTIP_MAX_WIDTH,
});
export const tooltipTextStyle = () => ({
  fontSize: fontSizes.small,
  lineHeight: 16,
  color: C.text,
  numberOfLines: 4,
});

export type TooltipPlacement = 'top' | 'bottom' | 'left' | 'right';

export function textTooltip(
  text: () => string | undefined,
  placement?: TooltipPlacement,
): JSX.Element {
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
const DARK = {
  ...defaultRuntimePalette.dark,
  accentHover: '#93c5fd',
  /** Text and icons on an accent fill. */
  onAccent: '#0d1016',
  /** The fill of the one action a view leads with (Send, a dialog's confirm): ink, not a hue. */
  action: '#eceff5',
  /** `action` hovered or pressed. */
  actionHover: '#d5dce7',
  /** Text and icons on an `action` fill. */
  onAction: '#11151d',
  /** Maka's own mark: the logo's blue. */
  brand: '#60a5fa',
  warning: '#fbbf24',
  danger: '#f87171',
  /** Lines and state layers are the ink (`text`) at a fixed opacity, so one reads alike on every
   * surface it crosses. `line` (10% in light, 11% in dark) frames a field or the panel's edge and
   * marks a focused composer. */
  line: '#eceff51c',
  /** The quiet line (6%, 7% in dark): what rests on the panel (a message, a tool's card, a menu)
   * and the rules that divide rows. */
  lineSoft: '#eceff511',
  /** A fill one step above `raised`: a control pressed or hovered there. Never a look's lines. */
  pressed: '#2b3344',
  success: '#4ade80',
  added: '#1a3326',
  removed: '#3a2228',
  /** Behind a dialog. */
  scrim: '#00000099',
  /** Under what floats: menus and popovers. */
  shadow: '#00000099',
  /** Light along a lifted surface's top edge. */
  highlight: '#ffffff0e',
};
const LIGHT: typeof DARK = {
  ...defaultRuntimePalette.light,
  accentHover: '#1d4ed8',
  onAccent: '#ffffff',
  action: '#141820',
  actionHover: '#2a3140',
  onAction: '#ffffff',
  brand: '#2563eb',
  warning: '#b45309',
  danger: '#b91c1c',
  line: '#1418201a',
  lineSoft: '#14182010',
  pressed: '#dfe4eb',
  success: '#15803d',
  added: '#e2f3e6',
  removed: '#fbe7e8',
  scrim: '#0c121c40',
  shadow: '#0c121c24',
  highlight: '#ffffff',
};
/** The default palette's colors in one appearance. */
export const defaultColors = (dark: boolean) => (dark ? DARK : LIGHT);
/** Whether `look` (null for the default palette) is dark: the window's appearance in effect
 * (`setColorScheme`), or with a look, whether its background is; terminals keep the dark
 * colors. */
const darkLook = (look: Look | null) => {
  if (platform.idiom === 'terminal') return true;
  const dark = colorScheme() !== 'light';
  return look ? darkBackground(look.cssVars[dark ? 'dark' : 'light'].background) : dark;
};
/** Whether the interface is dark. */
export const isDark = () => darkLook(appearance.look());
export const insetPanelShadow = () =>
  isDark() ? 'inset 0 1px 0 #ffffff0d, 0 2px 8px #00000038' : '0 1px 2px #0c121c0e';
/** Categorical series colors: the accent, then teal, violet, amber, rose and slate at one
 * lightness per appearance, each >= 3:1 on a card. Status colors stay for status. */
export const chartColors = () => [
  C.accent,
  ...(isDark()
    ? ['#68c4b8', '#b6a3f0', '#daa75d', '#ec93a8', '#a3b3c4']
    : ['#167f75', '#7460a7', '#93640c', '#a35166', '#627080']),
];
/** The shape of `look` (null for the default look) in the appearance in effect, or the one
 * `dark` names; terminals keep their own. */
export function lookShape(look: () => Look | null, dark?: boolean) {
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
    /** The shadow under what floats: the look's, farther and wider, or `builtIn` where it has none. */
    floatingShadow: (builtIn: string) => shadowOf(2) ?? builtIn,
  };
}
/** The shape of the look in effect. */
export const { radius, lineWidth, letterSpacing, raisedShadow, controlShadow, floatingShadow } =
  lookShape(() => appearance.look());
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
export function lookColors(look: () => Look | null, appearanceDark?: boolean): Colors {
  // The look's tokens and whether its background is dark, made once per look and appearance;
  // null for the default palette and in terminals.
  let made: { look: Look; dark: boolean; tokens: LookTokens; darkBackground: boolean } | null =
    null;
  const current = () => {
    if (platform.idiom === 'terminal') return null;
    const value = look();
    if (!value) return null;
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
export const fontSizes = {
  micro: 10,
  caption: 11,
  small: 12,
  secondary: 13,
  body: 14,
  /** A third-level heading in a reply: between reading text and a title. */
  subtitle: 15,
  title: 16,
  /** A second-level section heading in desktop chat replies. */
  section: 18,
  heading: 20,
  display: 24,
} as const;
/** The weights the interface uses; text carries no other. Text is light by default: `medium`
 * marks emphasis (a selected row, a control's label), `semibold` only a dialog's or page's
 * title, and section headers stay `regular` in `muted`. */
export const fontWeights = {
  regular: '400',
  medium: '500',
  semibold: '600',
  bold: '700',
} as const;
/** The greeting a new conversation leads with: large, tight, regular weight. */
export const displayTextStyle = {
  fontSize: fontSizes.display,
  lineHeight: 32,
  letterSpacing: -0.6,
  fontWeight: fontWeights.regular,
};
/** A section header in a list or rail (`Projects`, `Pinned`): small, medium and muted, a label
 * the rows under it outrank. */
export const sectionHeaderTextStyle = () => ({
  fontSize: fontSizes.small,
  lineHeight: 20,
  fontWeight: fontWeights.medium,
  color: C.muted,
});
/** A pane's, card's or dialog's title. */
export const titleTextStyle = {
  fontSize: fontSizes.title,
  lineHeight: 24,
  letterSpacing: -0.2,
  fontWeight: fontWeights.semibold,
};
/** A settings or top-level page heading. */
export const pageTitleTextStyle = {
  fontSize: fontSizes.heading,
  lineHeight: platform.idiom === 'terminal' ? 16 : 28,
  ...(platform.idiom === 'terminal' ? {} : { letterSpacing: -0.35 }),
  fontWeight: fontWeights.semibold,
};
/**
 * Semantic motion tokens aligned by usage with `transitions-ds/_tokens.css`.
 * Components read these by intent rather than picking raw millisecond literals.
 */
export const motion = {
  hoverIn: 120,
  hoverOut: 200,
  press: 80,
  release: 150,
  pressScale: 0.97,
  pressScaleIcon: 0.95,

  overlayEnter: 250,
  overlayExit: 150,
  panelEnter: 300,
  panelExit: 200,
  sheetEnter: 400,
  sheetExit: 250,
  toastEnter: 350,
  toastExit: 250,
  tooltipDelay: 80,
  tooltipEnter: 150,

  swapText: 150,
  swapIcon: 250,
  slide: 250,
  collapse: 250,

  listEnter: 250,
  listExit: 150,
  listCollapse: 200,
  stagger: 40,

  indicatorIn: 150,
  indicatorOut: 100,
  feedbackDelay: 300,
  feedbackMin: 500,
  shake: 280,
  spin: 800,
  pulse: 2000,

  /** What a press pushes aside: it has mass, so turned back halfway it keeps its speed, and it
   * settles without passing its place, where it would run into its neighbour. */
  weight: { stiffness: 420, damping: 41, mass: 1 },
  /** Something let go of by hand: it lands with a hint of give. */
  toss: { stiffness: 420, damping: 33, mass: 1 },

  ease: 'cubic-bezier(0.22, 1, 0.36, 1)',
  easeCurve: [0.22, 1, 0.36, 1] as readonly [number, number, number, number],
  easeExit: 'cubic-bezier(0.22, 1, 0.36, 1)',
  easePop: 'cubic-bezier(0.34, 1.36, 0.64, 1)',
  easePopCurve: [0.34, 1.36, 0.64, 1] as readonly [number, number, number, number],
  easeOut: 'ease-out',
  easeSwap: 'ease-in-out',
  easeDrawer: 'cubic-bezier(0.32, 0.72, 0, 1)',

  distanceEnter: 4,
  scaleModal: 0.96,
  scaleDropdownIn: 0.97,
  scaleDropdownOut: 0.99,
  scaleTooltip: 0.98,
} as const;

const EASE_TW = 'ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none';

export const readingMotion = {
  class: `transition-[opacity,transform] duration-${motion.overlayEnter} ${EASE_TW}`,
  startingClass: 'opacity-0 -translate-y-[4px]',
  endingClass: `opacity-0 duration-${motion.overlayExit}`,
};

export type DropdownPlacement = 'bottom' | 'top' | 'left' | 'right';
export type DropdownAlign = 'start' | 'center' | 'end';

function dropdownOrigin(placement: DropdownPlacement, align: DropdownAlign): string {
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

function dropdownEnterOffset(placement: DropdownPlacement): string {
  const px = motion.distanceEnter;
  if (placement === 'top') return `translate-y-[${px}px]`;
  if (placement === 'right') return `-translate-x-[${px}px]`;
  if (placement === 'left') return `translate-x-[${px}px]`;
  return `-translate-y-[${px}px]`;
}

function dropdownMotion(
  placement: DropdownPlacement,
  align: DropdownAlign,
): { base: string; starting: string; ending: string } {
  return {
    base: `${dropdownOrigin(placement, align)} transition-[opacity,transform] duration-${motion.overlayEnter} ${EASE_TW}`,
    starting: `opacity-0 scale-[${motion.scaleDropdownIn}] ${dropdownEnterOffset(placement)}`,
    ending: `opacity-0 scale-[${motion.scaleDropdownOut}] duration-${motion.overlayExit}`,
  };
}

export function dropdownMotionProps(
  placement: DropdownPlacement = 'bottom',
  align: DropdownAlign = 'start',
): {
  popupClass?: string;
  popupStartingClass?: string;
  popupEndingClass?: string;
} {
  if (platform.idiom === 'terminal') return {};
  const m = dropdownMotion(placement, align);
  return {
    popupClass: m.base,
    popupStartingClass: m.starting,
    popupEndingClass: m.ending,
  };
}

export function overlayMotionProps(
  placement: DropdownPlacement = 'bottom',
  align: DropdownAlign = 'start',
): {
  class?: string;
  startingClass?: string;
  endingClass?: string;
} {
  if (platform.idiom === 'terminal') return {};
  const m = dropdownMotion(placement, align);
  return {
    class: m.base,
    startingClass: m.starting,
    endingClass: m.ending,
  };
}

/** Keeps an anchored `Overlay` mounted on its last valid anchor through exit, freezing input while closing. */
export function AnimatedOverlay(props: {
  open: boolean;
  anchor: OverlayProps['anchor'] | null | undefined;
  placement?: DropdownPlacement;
  align?: DropdownAlign;
  offset?: number;
  margin?: number;
  onPosition?: OverlayProps['onPosition'];
  onPressOutside?: OverlayProps['onPressOutside'];
  onCancel?: OverlayProps['onCancel'];
  onClosed?: () => void;
  accessibilityLabel?: string;
  style?: ViewStyle;
  children: JSX.Element;
}) {
  const terminal = platform.idiom === 'terminal';
  if (terminal) {
    let wasOpen = false;
    effect(() => {
      const nowOpen = props.open && props.anchor != null;
      if (wasOpen && !nowOpen) props.onClosed?.();
      wasOpen = nowOpen;
    });
    return (
      <If when={props.open && props.anchor != null}>
        <Overlay
          anchor={props.anchor!}
          placement={props.placement}
          align={props.align}
          offset={props.offset}
          margin={props.margin}
          onPosition={props.onPosition}
          onPressOutside={props.onPressOutside}
          onCancel={props.onCancel}
          accessibilityLabel={props.accessibilityLabel}
          style={props.style}
        >
          {props.children}
        </Overlay>
      </If>
    );
  }
  const phase = signal<'open' | 'closing' | 'closed'>('closed');
  const lastAnchor = signal<OverlayProps['anchor'] | null>(null);
  effect(() => {
    if (props.open && props.anchor != null) {
      lastAnchor.set(props.anchor);
      phase.set('open');
    } else if (untracked(phase) === 'open') {
      phase.set('closing');
    }
  });
  const anim = () => overlayMotionProps(props.placement ?? 'bottom', props.align ?? 'start');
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
        style={{ backgroundColor: 'transparent', pointerEvents: 'box-none' }}
      >
        <Presence
          when={phase() === 'open'}
          class={anim().class}
          startingClass={anim().startingClass}
          endingClass={anim().endingClass}
          style={[props.style, phase() === 'open' ? undefined : { pointerEvents: 'none' }]}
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
      </Overlay>
    </If>
  );
}

function tooltipOrigin(placement: TooltipPlacement): string {
  if (placement === 'bottom') return 'origin-top';
  if (placement === 'left') return 'origin-right';
  if (placement === 'right') return 'origin-left';
  return 'origin-bottom';
}

/**
 * Shared Tooltip motion props: 80ms delay, 150ms scale(0.98) ease-out enter, instant 0ms exit.
 */
export function tooltipMotionProps(placement: TooltipPlacement = 'top'): {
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

export function inspectorPanelMotionProps(variant: 'docked' | 'floating' = 'docked'): {
  class?: string;
  startingClass?: string;
  endingClass?: string;
} {
  if (platform.idiom === 'terminal') return {};
  if (variant === 'floating') {
    return {
      class: `transition-[opacity,transform] duration-${motion.overlayEnter} ${EASE_TW}`,
      startingClass: `opacity-0 translate-x-[16px] scale-[${motion.scaleTooltip}]`,
      endingClass: `opacity-0 translate-x-[10px] scale-[${motion.scaleDropdownOut}] duration-${motion.overlayExit}`,
    };
  }
  return {
    class: `transition-[opacity,transform] duration-${motion.panelEnter} ${EASE_TW}`,
    startingClass: 'opacity-0 translate-x-[12px]',
    endingClass: `opacity-0 translate-x-[8px] duration-${motion.panelExit}`,
  };
}

export function inspectorLayoutTransition(opening: boolean) {
  return {
    type: 'bezier' as const,
    bezier: [...motion.easeCurve] as [number, number, number, number],
    duration: opening ? motion.panelEnter : motion.panelExit,
  };
}

/** How long motion takes: `fast` for press and hover feedback, `base` for what appears or
 * moves in place, `slow` for what crosses the window. */
export const durations = { fast: 150, base: 200, slow: 300 } as const;
/** The one curve the interface moves on: a quick start that settles long (ease-out-expo). Color
 * and opacity change at `fast`; what moves or resizes takes `base` or `slow`. */
export const easeOut = [0.16, 1, 0.3, 1] as const;
/** Subtle state transition for desktop interactive surfaces; disabled on terminal. */
export const interactiveTransition = () =>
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
export const chatBodyTextStyle = () =>
  platform.idiom === 'terminal'
    ? bodyTextStyle
    : {
        ...bodyTextStyle,
        fontWeight: fontWeights.regular,
        lineHeight: appearance.chatLineSpacing() === 'compact' ? 20 : 22.4,
      };
/** A conversation's text: the body style with the look's letter spacing. */
export const readingTextStyle = () => {
  const spacing = letterSpacing();
  const body = chatBodyTextStyle();
  return spacing ? { ...body, letterSpacing: spacing } : body;
};
type SideMarkPartStyles = {
  mark: {
    backgroundColor?: string;
    borderRadius?: number;
    textDecorationStyle?: 'dashed';
    textDecorationColor: string;
    textDecorationThickness?: number;
  };
  activeMark: {
    color: string;
    backgroundColor?: string;
    borderRadius?: number;
    textDecorationStyle?: 'solid';
    textDecorationColor: string;
    textDecorationThickness?: number;
  };
};
let sideMarkStylesCache: { key: string; value: SideMarkPartStyles } | null = null;
/** Shared TextView part styles for side-question and draft-quote inline passage marks. */
export const sideMarkStyles = (): SideMarkPartStyles => {
  const background = C.background;
  const foreground = C.text;
  const primary = C.accent;
  const look = appearance.look();
  const high = highContrast();
  const markRadius = radius(3);
  const key = [platform.idiom, background, foreground, primary, high ? 1 : 0, markRadius].join('|');
  if (sideMarkStylesCache?.key === key) return sideMarkStylesCache.value;
  const palette = sideMarkPalette({ background, foreground, primary }, look);
  const value: SideMarkPartStyles =
    platform.idiom === 'terminal'
      ? {
          mark: { textDecorationColor: palette.activeUnderline },
          activeMark: {
            color: palette.activeUnderline,
            textDecorationColor: palette.activeUnderline,
          },
        }
      : {
          mark: {
            backgroundColor: palette.tint,
            borderRadius: markRadius,
            textDecorationStyle: 'dashed' as const,
            textDecorationColor: palette.underline,
            textDecorationThickness: 1.5,
          },
          activeMark: {
            color: foreground,
            backgroundColor: palette.activeTint,
            borderRadius: markRadius,
            textDecorationStyle: 'solid' as const,
            textDecorationColor: palette.activeUnderline,
            textDecorationThickness: 2,
          },
        };
  sideMarkStylesCache = { key, value };
  return value;
};
export const secondaryTextStyle = {
  fontSize: fontSizes.secondary,
  lineHeight: platform.idiom === 'terminal' ? 16 : 20,
};
/** True on touch-primary idioms (phone / pad) where hover is absent and <16px inputs auto-zoom on iOS Safari. */
export const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
export const inputTextStyle = {
  fontSize: isTouchIdiom() ? 16 : fontSizes.body,
  lineHeight: platform.idiom === 'terminal' ? 16 : isTouchIdiom() ? 22 : 20,
};
export const captionTextStyle = {
  fontSize: fontSizes.secondary,
  lineHeight: platform.idiom === 'terminal' ? 16 : 20,
};
/** Optical text style for single-line sidebar row labels. */
export const sidebarLabelStyle: TextStyle =
  platform.idiom === 'terminal'
    ? { fontSize: fontSizes.secondary, lineHeight: 16 }
    : {
        fontSize: fontSizes.secondary,
        lineHeight: 18,
        transform: [{ translateY: -0.5 }],
      };
/** Single-line text that truncates with an ellipsis instead of hard-clipping characters. */
export const singleLineText = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;
/** Prevents lone trailing words on static multi-line descriptions; omitted on terminal cells. */
export const prettyTextClass = platform.idiom === 'terminal' ? undefined : 'text-pretty';
export const codeTextStyle = {
  fontFamily: 'monospace',
  fontSize: fontSizes.secondary,
  lineHeight: platform.idiom === 'terminal' ? 16 : 20,
};
// Rounded Input clipping rasterizes the editor on a cell surface.
export const inputBorderRadius = () => (platform.idiom === 'terminal' ? 0 : radius(8));
export const compact = () => windowSize().height < 480;
/** A control's name and its shortcut, in the keys of the platform the app runs on. */
export const shortcut = (label: string, keystroke: string) =>
  `${label} · ${keymap.label(keystroke)}`;
export const controlStyle = () =>
  ({
    minHeight: isTouchIdiom() ? 36 : 32,
    paddingHorizontal: 10,
    paddingVertical: platform.idiom === 'terminal' ? 8 : 6,
    borderRadius: platform.idiom === 'terminal' ? radius(8) : radius(PILL),
    justifyContent: 'center',
  }) as const;
export const composerToolbarIconSize =
  platform.idiom === 'terminal' ? 16 : isTouchIdiom() ? 16 : 14;
export const composerToolbarChevronSize = platform.idiom === 'terminal' ? 16 : 12;
export const composerIconSlot = {
  width: platform.idiom === 'terminal' ? 32 : isTouchIdiom() ? 34 : 28,
  height: platform.idiom === 'terminal' ? 32 : isTouchIdiom() ? 34 : 28,
  flexShrink: 0,
  alignItems: 'center',
  justifyContent: 'center',
} as const;

export const toolbarControlStyle = () =>
  ({
    ...controlStyle(),
    paddingHorizontal: platform.idiom === 'terminal' ? 12 : 8,
  }) as const;
/** A text or icon control in a conversation header: the header's controls share one 28-point height on the desktop. */
export const headerControlStyle = () =>
  platform.idiom === 'terminal'
    ? toolbarControlStyle()
    : ({ ...toolbarControlStyle(), minHeight: 28, height: 28, paddingVertical: 0 } as const);
export const composerToolbarControlStyle = () =>
  platform.idiom === 'terminal'
    ? toolbarControlStyle()
    : ({
        ...toolbarControlStyle(),
        minHeight: 28,
        height: 28,
        paddingHorizontal: 6,
        paddingVertical: 0,
      } as const);
/** Leading icon/mark/chevron slot width shared by desktop stream rows. */
export const DISCLOSURE_LEADING_SLOT = 16;
/** Gap between the leading slot and label lane on desktop stream rows. */
export const DISCLOSURE_GAP = 8;
/**
 * Horizontal padding of the disclosure rows in a turn (status, process group,
 * thinking, tool). The desktop gives them one value so their chevrons and
 * trailing states line up; the terminal keeps its own cell layout.
 */
export const disclosureInset = (terminal: number) => (platform.idiom === 'terminal' ? terminal : 8);
/**
 * Where a disclosure row's text starts, past its 16-point glyph and gap: the
 * text lane its expanded content shares. The terminal keeps each row's own
 * cell layout.
 */
export const disclosureContentInset = (terminal: number) =>
  platform.idiom === 'terminal' ? terminal : DISCLOSURE_LEADING_SLOT + DISCLOSURE_GAP;
/**
 * A switch or action row among labelled text fields. On the desktop it gets the
 * fields' box, so its inset text lines up with the text typed in them.
 */
export const fieldBoxStyle = () =>
  platform.idiom === 'terminal'
    ? {}
    : { borderWidth: lineWidth(), borderColor: C.line, backgroundColor: C.background };
// State layers. Hover, press, selection and keyboard focus lay the ink over whatever the element
// rests on, so a state reads alike on the sidebar, the panel, a sheet or a menu and no surface needs
// a hover fill of its own. Dark layers are a little stronger so they look equal. A transparent
// element takes `stateLayer(state)` as its fill; one with a fill of its own takes
// `layered(fill, state)`. A hover also raises the label one text level where it was muted.
// Terminals keep their solid steps.
const STATE_ALPHA = {
  /** A sidebar row hovered: the quietest step. */
  quiet: { light: 0.042, dark: 0.048 },
  hover: { light: 0.06, dark: 0.075 },
  selected: { light: 0.075, dark: 0.09 },
  press: { light: 0.09, dark: 0.11 },
} as const;
const TERMINAL_STATE = {
  quiet: 'raised',
  hover: 'raised',
  selected: 'raised',
  press: 'pressed',
} as const;
export type State = keyof typeof STATE_ALPHA;
const alphaHex = (alpha: number) =>
  Math.round(alpha * 255)
    .toString(16)
    .padStart(2, '0');
/** Whether the look in effect draws its states, lines and focus strongly. */
export const highContrast = () => {
  const value = platform.idiom === 'terminal' ? null : appearance.look();
  return !!value && lookChoice(value, 'contrast') === 'high';
};
/** The ink's opacity for `state` in a light or dark appearance; high contrast draws it stronger. */
export const stateAlphaOf = (state: State, dark: boolean, high: boolean) =>
  STATE_ALPHA[state][dark ? 'dark' : 'light'] * (high ? 1.7 : 1);
const stateAlpha = (state: State) => stateAlphaOf(state, isDark(), highContrast());
/** The ink at `alpha`: a line, a layer or a ring that reads alike on any surface. */
export const ink = (alpha: number) => `${C.text}${alphaHex(alpha)}`;
/** The `state` layer as a fill, for an element that is transparent at rest. */
export const stateLayer = (state: State) =>
  platform.idiom === 'terminal' ? C[TERMINAL_STATE[state]] : ink(stateAlpha(state));
/** `fill` with the `state` layer laid over it, for an element with a fill of its own. */
export const layered = (fill: string, state: State) =>
  platform.idiom === 'terminal' ? C[TERMINAL_STATE[state]] : mix(fill, C.text, stateAlpha(state));
/** A selected row: the selected layer and a 1-point ring of ink inside its edge. */
export const selectedRowStyle = () =>
  platform.idiom === 'terminal'
    ? { backgroundColor: C.raised }
    : {
        backgroundColor: stateLayer('selected'),
        boxShadow: `inset 0 0 0 1px ${highContrast() ? C.line : ink(isDark() ? 0.06 : 0.055)}`,
      };
/** The ring keyboard focus draws: the accent at 55%, so it marks without shouting; solid in high
 * contrast. */
export const focusRingColor = () => `${C.accent.slice(0, 7)}${highContrast() ? 'ff' : '8c'}`;
export const controlHoverStyle = () => ({ backgroundColor: stateLayer('hover') });
export const controlFocusStyle = () => ({
  backgroundColor: stateLayer('hover'),
  borderColor: C.accent,
});
/** Focus for a control that rests on a card: the same layer, which reads on any fill. */
export const cardFocusStyle = controlFocusStyle;
export const controlDisabledStyle =
  platform.idiom === 'terminal' ? { backgroundColor: C.background } : { opacity: 0.5 };
// Focus styles apply to keyboard focus only, so a ring keeps it apart from hover.
export const quietFocusStyle = () =>
  platform.idiom === 'terminal'
    ? { backgroundColor: C.raised }
    : {
        outlineStyle: 'solid' as const,
        outlineWidth: 2,
        outlineColor: focusRingColor(),
        outlineOffset: -2,
      };
export const quietHoverStyle = () => ({ backgroundColor: stateLayer('hover') });
/** Keyboard focus on an `action` button: a ring outside it in the accent, the fill and its label
 * unchanged, so focus reads apart from hover and never costs the label contrast. */
export const actionFocusStyle = () =>
  platform.idiom === 'terminal'
    ? { backgroundColor: C.actionHover }
    : {
        outlineStyle: 'solid' as const,
        outlineWidth: 2,
        outlineColor: focusRingColor(),
        outlineOffset: 2,
      };
/** Keyboard focus on a solid color swatch: an outer accent ring on desktop, accent border on
 * terminal so focus never hides the swatch's own fill. */
export const swatchFocusStyle = () =>
  platform.idiom === 'terminal'
    ? { borderColor: C.accent }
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
export function lookDepth(look: () => Look | null, dark?: boolean) {
  const colors = lookColors(look, dark);
  const { raisedShadow, controlShadow, floatingShadow } = lookShape(look, dark);
  const terminal = platform.idiom === 'terminal';
  const elevation = () => lookElevation(look());
  const darkInk = () => darkBackground(colors.background);
  const lit = () => elevation() === 'lifted';
  const inked = (alpha: number) => `${colors.text}${alphaHex(alpha)}`;
  const lift = (big: [number, number, number], small: [number, number, number]) => {
    const dark = darkInk();
    const shade = (alpha: number) =>
      dark ? `#000000${alphaHex(Math.min(1, alpha * 6))}` : inked(alpha);
    const top = lit() ? `inset 0 1px 0 ${colors.highlight}, ` : '';
    return `${top}0 ${big[0]}px ${big[1]}px ${big[2]}px ${shade(0.06)}, 0 ${small[0]}px ${small[1]}px ${small[2]}px ${shade(0.03)}`;
  };
  const shadow = (level: 1 | 2 | 3) =>
    level === 1
      ? lift([14, 34, -10], [2, 6, -1])
      : level === 2
        ? lift([14, 36, -4], [4, 12, -2])
        : lift([24, 56, -12], [6, 16, -4]);
  return {
    /** A 1-point top-edge highlight for frameless floating popups whose drop shadow comes from
     * the OS. */
    topHighlightStyle: () =>
      terminal || !lit() ? {} : { boxShadow: `inset 0 1px 0 ${colors.highlight}` },
    /** Level 2, the one shadow under what floats (menus, popovers, a floating composer). */
    floatingElevation: () => floatingShadow(shadow(2)),
    /** Level 3, a modal dialog's shadow: the floating one, farther. */
    dialogElevation: () => floatingShadow(shadow(3)),
    /** Level 1: a look's own raised shadow, else the lift; none for a flat look. */
    sheetElevation: () => {
      const own = raisedShadow();
      if ('boxShadow' in own) return own;
      return terminal || !lit() ? {} : { boxShadow: shadow(1) };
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
    /** The active thumb inside a segmented control's `ink(0.055)` well. In lifted light mode the
     * well already frames the white thumb, so a soft drop shadow alone avoids a heavy double-border
     * bottom; dark, flat, high-contrast and custom-shadow looks retain the defining ink ring. */
    segmentedThumbStyle: () => {
      if (terminal) return { backgroundColor: colors.raised };
      const value = look();
      const high = !!value && lookChoice(value, 'contrast') === 'high';
      const ring = `inset 0 0 0 1px ${high ? colors.line : inked(0.07)}`;
      const own = controlShadow();
      const boxShadow =
        'boxShadow' in own
          ? `${ring}, ${own.boxShadow}`
          : lit()
            ? high
              ? `${ring}, 0 1px 2px ${darkInk() ? '#0000004d' : inked(0.06)}`
              : darkInk()
                ? `inset 0 1px 0 ${colors.highlight}, ${ring}, 0 1px 2px #0000004d`
                : `0 1px 2px ${inked(0.045)}`
            : ring;
      return { backgroundColor: colors.sheet, boxShadow };
    },
    /** A selected row resting on the sidebar chrome (`C.chrome`): crisp sheet surface when chrome
     * and sheet have distinct luminance, falling back to a tinted selection layer on low-contrast
     * dark flat or high-contrast presets (`mono`, `terminal`, `contrast`). */
    sidebarSelectedRowStyle: () => {
      if (terminal) return { backgroundColor: colors.raised };
      const value = look();
      const high = !!value && lookChoice(value, 'contrast') === 'high';
      if (contrast(colors.sheet, colors.chrome) < SIDEBAR_SHEET_MIN_CONTRAST) {
        return {
          backgroundColor: inked(stateAlphaOf('selected', darkInk(), high)),
          boxShadow: `inset 0 0 0 1px ${high ? colors.line : inked(darkInk() ? 0.06 : 0.055)}`,
        };
      }
      const ring = `inset 0 0 0 1px ${high ? colors.line : inked(darkInk() ? 0.09 : 0.05)}`;
      const own = controlShadow();
      const boxShadow =
        'boxShadow' in own
          ? `${ring}, ${own.boxShadow}`
          : lit()
            ? darkInk()
              ? `inset 0 1px 0 ${colors.highlight}, ${ring}`
              : high
                ? `${ring}, 0 1px 2px ${inked(0.06)}`
                : ring
            : ring;
      return { backgroundColor: colors.sheet, boxShadow };
    },
    /** The highlight along a field's top edge, null where the look draws none. */
    fieldHighlight: () => (terminal || !lit() ? null : darkInk() ? '#ffffff0d' : colors.highlight),
  };
}
/** Minimum luminance contrast between `sheet` and `chrome` required to use `sheet` as a distinct
 * selected sidebar row fill instead of a translucent selection layer. */
const SIDEBAR_SHEET_MIN_CONTRAST = 1.07;
/** Whether the active look uses `C.sheet` (vs a translucent selection layer) for selected sidebar rows. */
export const sidebarSelectedUsesSheet = () =>
  platform.idiom !== 'terminal' && contrast(C.sheet, C.chrome) >= SIDEBAR_SHEET_MIN_CONTRAST;
/** The elevation of the look in effect. */
export const {
  topHighlightStyle,
  floatingElevation,
  dialogElevation,
  sheetElevation,
  raisedControlStyle,
  segmentedThumbStyle,
  sidebarSelectedRowStyle,
  fieldHighlight,
} = lookDepth(() => appearance.look());
/** A container resting on the content panel: a tool's card, a summary, a settings group. Level 0:
 * the sheet's fill and a `lineSoft` line; `lifted` raises it to level 1, as a message is. Fills are
 * kept for state. */
export const sheetStyle = (corner = 12, lifted = false) => ({
  backgroundColor: C.sheet,
  borderWidth: lineWidth(),
  borderColor: C.lineSoft,
  borderRadius: radius(corner),
  ...(lifted ? sheetElevation() : {}),
});
export { controlWellRadius, PILL };
export const COMPOSER_CORNER = 18;
export const composerColumnStyle = {
  width: '100%',
  maxWidth: 800,
  alignSelf: 'center',
  paddingHorizontal: 16,
} as const;
export const roomComposerColumnStyle = {
  ...composerColumnStyle,
  maxWidth: 960,
  paddingHorizontal: 24,
} as const;
/** The composer's two rings. The tray, a band in the sidebar's fill ringed by `lineSoft`, holds what
 * the conversation docks above the field (its details, a warning) and frames the field, a lifted
 * sheet with its own ring. `corner` is the field's radius; the tray's is concentric with it.
 * Terminals draw their own composer. */
export const COMPOSER_TRAY_INSET = 4;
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
export const floatingStyle = () => ({
  padding: 4,
  minHeight: 0,
  maxWidth:
    platform.idiom === 'desktop' && platform.os !== 'web'
      ? ('100%' as const)
      : Math.max(0, windowSize().width - 16),
  backgroundColor: C.floating,
  borderWidth: lineWidth(),
  borderColor: C.lineSoft,
  borderRadius: radius(12),
  ...(platform.idiom === 'terminal' ? {} : { boxShadow: floatingElevation() }),
});
/** A menu row: a 16-point icon lane at 12 points from the surface's edge, the
 * text lane at 36, and a trailing lane for the check, shortcut or chevron. */
export const menuRowStyle = () => ({
  minHeight: 32,
  paddingHorizontal: 8,
  paddingVertical: platform.idiom === 'terminal' ? 8 : 6,
  borderRadius: radius(8),
  flexDirection: 'row' as const,
  alignItems: 'center' as const,
  justifyContent: 'flex-start' as const,
  gap: 8,
});
/** Hover and keyboard focus look alike in a menu: one row is current. */
export const menuRowHoverStyle = () => ({ backgroundColor: stateLayer('hover') });
export const menuDetailTextStyle = {
  fontSize: fontSizes.small,
  lineHeight: platform.idiom === 'terminal' ? 16 : 18,
};
export const menuLabelStyle = () => ({
  ...sectionHeaderTextStyle(),
  paddingHorizontal: 8,
  paddingTop: 8,
  paddingBottom: 4,
});
export const menuSeparatorStyle = () => ({
  height: 1,
  backgroundColor: C.lineSoft,
  marginVertical: 4,
  marginHorizontal: 8,
});
export const quietActiveStyle = () => ({ backgroundColor: stateLayer('press') });
/** Hover/press layers for a button that owns its own solid fill. */
export const filledHoverStyle = (fill: string) => ({ backgroundColor: layered(fill, 'hover') });
export const filledActiveStyle = (fill: string) => ({ backgroundColor: layered(fill, 'press') });
/** `action` pressed: one step further toward `onAction` than `actionHover`. */
export const actionPressColor = () =>
  platform.idiom === 'terminal'
    ? C.pressed
    : mix(C.actionHover, C.onAction, isDark() ? 0.14 : 0.12);
export const actionHoverStyle = () => ({ backgroundColor: C.actionHover });
export const actionActiveStyle = () => ({ backgroundColor: actionPressColor() });

export const SWITCH_TRACK_CLASS = 'w-[32px] h-[16px] p-[3px] flex-row items-center';
export const SWITCH_THUMB_CLASS =
  'size-[10px] checked:translate-x-[16px] rtl:checked:-translate-x-[16px] transition-transform duration-200 ease-[cubic-bezier(0.34,1.36,0.64,1)] motion-reduce:transition-none';
export const switchTrackStyle = (checked: boolean, disabled = false) => ({
  borderRadius: radius(PILL),
  backgroundColor: checked && !disabled ? C.accent : C.pressed,
  ...(platform.idiom === 'terminal'
    ? {}
    : { transition: `colors ${motion.hoverIn}ms ${motion.ease}` }),
});
export const switchThumbStyle = (checked: boolean, disabled = false) => ({
  // Inside the track's 3pt padding, so the two corners stay concentric.
  borderRadius: Math.max(0, radius(PILL) - 3),
  backgroundColor: checked && !disabled ? C.onAccent : C.secondary,
});

/**
 * Shared desktop hover/focus reveal classes for message action bars.
 * Always visible on terminal, touch idioms, or while an inline menu/popover is open;
 * animates opacity over 200ms on desktop unless Reduce Motion is enabled.
 */
export function hoverRevealClass(options?: { readonly keepVisible?: boolean }): string | undefined {
  if (platform.idiom === 'terminal' || isTouchIdiom()) return undefined;
  const transition = reduceMotion()
    ? ''
    : ' transition-opacity duration-200 ease-[cubic-bezier(0,0,0.2,1)]';
  if (options?.keepVisible) return `opacity-100${transition}`;
  return `opacity-0 group-hover:opacity-100 group-focus-within:opacity-100${transition}`;
}

export type ButtonSurface = 'quiet' | 'subtle' | 'filled' | 'action' | 'bare';
export type ButtonPressScale = 'default' | 'icon' | 'none';

type BaseButtonProps = Parameters<typeof BaseButton>[0];
type ButtonForwardProps = Omit<BaseButtonProps, 'hoverStyle' | 'activeStyle'>;

export type ButtonProps = ButtonForwardProps & {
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
export function useDelayedLoading(
  loading: () => boolean,
  options?: { delay?: number; minHold?: number },
): () => boolean {
  const delay = options?.delay ?? motion.feedbackDelay;
  const minHold = options?.minHold ?? motion.feedbackMin;
  const shown = signal(false);
  let shownAt: number | null = null;
  let revealTimer: ReturnType<typeof setTimeout> | null = null;
  let hideTimer: ReturnType<typeof setTimeout> | null = null;

  const clearTimers = () => {
    if (revealTimer !== null) {
      clearTimeout(revealTimer);
      revealTimer = null;
    }
    if (hideTimer !== null) {
      clearTimeout(hideTimer);
      hideTimer = null;
    }
  };

  effect(() => {
    if (loading()) {
      if (hideTimer !== null) {
        clearTimeout(hideTimer);
        hideTimer = null;
      }
      if (untracked(shown) || revealTimer !== null) return;
      if (delay <= 0) {
        shownAt = Date.now();
        shown.set(true);
        return;
      }
      revealTimer = setTimeout(() => {
        revealTimer = null;
        shownAt = Date.now();
        shown.set(true);
      }, delay);
      return;
    }
    if (revealTimer !== null) {
      clearTimeout(revealTimer);
      revealTimer = null;
    }
    if (!untracked(shown)) return;
    const elapsed = shownAt === null ? minHold : Date.now() - shownAt;
    const remaining = minHold - elapsed;
    if (remaining <= 0) {
      shownAt = null;
      shown.set(false);
      return;
    }
    if (hideTimer === null) {
      hideTimer = setTimeout(() => {
        hideTimer = null;
        shownAt = null;
        shown.set(false);
      }, remaining);
    }
  });

  cleanup(clearTimers);
  return shown;
}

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

type IconName = Parameters<typeof Icon>[0]['name'];

/** Dual-slot icon cross-fade + scale swap (`motion.swapIcon`), plain icon on terminal. */
export function IconSwap(props: {
  name: IconName;
  size?: number;
  color: string;
  filled?: boolean;
}) {
  const terminal = platform.idiom === 'terminal';
  const size = () => props.size ?? 16;
  const slotA = signal<IconName>(untracked(() => props.name));
  const slotB = signal<IconName | null>(null);
  const activeSlot = signal<'a' | 'b'>('a');

  effect(() => {
    const next = props.name;
    const current = untracked(activeSlot);
    const shown = untracked(current === 'a' ? slotA : slotB);
    if (next === shown) return;
    if (terminal) {
      slotA.set(next);
      slotB.set(null);
      activeSlot.set('a');
      return;
    }
    if (current === 'a') {
      slotB.set(next);
      activeSlot.set('b');
    } else {
      slotA.set(next);
      activeSlot.set('a');
    }
  });

  const slotStyle = (shown: boolean): ViewStyle => ({
    position: 'absolute',
    top: 0,
    right: 0,
    bottom: 0,
    left: 0,
    alignItems: 'center',
    justifyContent: 'center',
    opacity: shown ? 1 : 0,
    scale: shown || reduceMotion() ? 1 : 0.25,
    transition: `opacity ${motion.swapIcon}ms ${motion.easeSwap}, transform ${motion.swapIcon}ms ${motion.easeSwap}`,
  });

  return (
    <If
      when={!terminal}
      else={<Icon name={props.name} size={size()} color={props.color} filled={props.filled} />}
    >
      <View
        accessibilityElementsHidden
        style={[
          {
            width: size(),
            height: size(),
            position: 'relative',
            alignItems: 'center',
            justifyContent: 'center',
            flexShrink: 0,
          },
          { pointerEvents: 'none' },
        ]}
      >
        <View style={slotStyle(activeSlot() === 'a')}>
          <Icon name={slotA()} size={size()} color={props.color} filled={props.filled} />
        </View>
        <View style={slotStyle(activeSlot() === 'b')}>
          <If when={slotB() !== null}>
            <Icon name={slotB()!} size={size()} color={props.color} filled={props.filled} />
          </If>
        </View>
      </View>
    </If>
  );
}

/** Subtle vertical slide + opacity nudge when a live counter updates; silent on initial mount. */
export function SubtleNumber(props: { value: number | string; style?: TextStyle }) {
  const terminal = platform.idiom === 'terminal';
  if (terminal) return <Text style={props.style}>{String(props.value)}</Text>;
  const progress = createAnimatedValue(1);
  const direction = signal<1 | -1>(1);
  let last = untracked(() => props.value);
  effect(() => {
    const next = props.value;
    if (next === last) return;
    const prevNum = Number(last);
    const nextNum = Number(next);
    direction.set(
      Number.isFinite(prevNum) && Number.isFinite(nextNum) && nextNum < prevNum ? -1 : 1,
    );
    last = next;
    if (reduceMotion()) {
      progress.stop();
      progress.set(1);
      return;
    }
    progress.stop();
    progress.set(0);
    void progress.timing(1, {
      duration: motion.swapText,
      easing: Easing.bezier(...motion.easeCurve),
    });
  });
  cleanup(() => progress.stop());
  return (
    <View
      style={{
        opacity: progress.interpolate({ inputRange: [0, 1], outputRange: [0.35, 1] }),
        transform: [
          {
            translateY: progress.interpolate({
              inputRange: [0, 1],
              outputRange: [direction() * 3, 0],
            }),
          },
        ],
      }}
    >
      <Text style={props.style}>{String(props.value)}</Text>
    </View>
  );
}

/** Search/filter clear button with Presence scale/fade and exit-window press guard. */
export function SearchClearButton(props: {
  visible: boolean;
  label?: string;
  size?: number;
  compact?: boolean;
  onPress(): void;
}) {
  const terminal = platform.idiom === 'terminal';
  const label = () => props.label ?? tr('Clear');
  return (
    <Presence
      when={props.visible}
      class={
        terminal
          ? undefined
          : `transition-[opacity,transform] duration-${motion.indicatorIn} ${EASE_TW}`
      }
      startingClass={terminal ? undefined : 'opacity-0 scale-[0.75]'}
      endingClass={terminal ? undefined : `opacity-0 scale-[0.75] duration-${motion.indicatorOut}`}
      style={{ flexShrink: 0, pointerEvents: props.visible ? 'auto' : 'none' }}
    >
      <Button
        pressScale="icon"
        accessibilityLabel={label()}
        tooltip={textTooltip(label)}
        disabled={!props.visible}
        onPress={() => {
          if (props.visible) props.onPress();
        }}
        style={{
          width: props.compact ? 20 : 24,
          height: props.compact ? 20 : 24,
          borderRadius: radius(PILL),
          alignItems: 'center',
          justifyContent: 'center',
          flexShrink: 0,
        }}
        hoverStyle={quietHoverStyle()}
        activeStyle={quietActiveStyle()}
        focusVisibleStyle={quietFocusStyle()}
      >
        <Icon name="close" size={props.size ?? 12} color={C.muted} />
      </Button>
    </Presence>
  );
}

export function IconButton(props: {
  compact?: boolean;
  label: string;
  tooltip?: string;
  icon: IconName;
  selected?: boolean;
  disabled?: boolean;
  focusable?: boolean;
  onPressDown?: () => void;
  onPressUp?: () => void;
  onPress: () => void;
}) {
  const iconColor = () => (props.selected ? C.accentText : C.muted);
  const compactIcon = () =>
    Boolean(props.compact) && platform.idiom !== 'terminal' && !isTouchIdiom();
  return (
    <Button
      pressScale="icon"
      accessibilityLabel={props.label}
      tooltip={textTooltip(() => props.tooltip ?? props.label)}
      selected={props.selected}
      disabled={props.disabled}
      focusable={props.focusable}
      onPressDown={props.onPressDown}
      onPressUp={props.onPressUp}
      onPress={props.onPress}
      style={{
        ...controlStyle(),
        width: compactIcon() ? 24 : 32,
        minHeight: compactIcon() ? 24 : 32,
        paddingVertical: compactIcon() ? 4 : 8,
        paddingHorizontal: compactIcon() ? 4 : 8,
        alignItems: 'center',
        flexShrink: 0,
      }}
    >
      <IconSwap
        name={props.icon}
        size={compactIcon() ? 14 : 16}
        color={iconColor()}
        filled={props.selected}
      />
    </Button>
  );
}

export const disclosureTitleStyle = { ...captionTextStyle, flex: 1, minWidth: 0 } as const;

/**
 * Glides what a disclosure moves when the user opens or folds it. Rows it
 * reveals appear in place at once, so they can be pressed from the first frame.
 */
export function animateDisclosure() {
  if (!reduceMotion())
    LayoutAnimation.configureNext({
      duration: motion.collapse,
      update: { type: 'spring', ...motion.weight },
      delete: { type: 'easeOut', property: 'opacity', duration: motion.listExit },
    });
}
export function DisclosureChevron(props: { open: boolean; size?: number; color?: string }) {
  const color = () => props.color ?? C.secondary;
  return (
    <If
      when={platform.idiom !== 'terminal'}
      else={<Icon name={props.open ? 'down' : 'right'} size={props.size} color={color()} />}
    >
      <View
        style={{
          rotate: props.open ? '90deg' : '0deg',
          transition: `transform ${motion.collapse}ms ${motion.ease}`,
        }}
      >
        <Icon name="right" size={props.size} color={color()} />
      </View>
    </If>
  );
}
export function Disclosure(props: {
  label: string;
  tooltip?: string;
  open: boolean;
  foldable?: boolean;
  reserveChevron?: boolean;
  /** On the desktop, what the row is, in place of the chevron. */
  icon?: Parameters<typeof Icon>[0]['name'];
  /** Optional desktop-only vertical optical nudge inside the 16×16 leading icon slot. */
  iconOffsetY?: number;
  /**
   * On the desktop, when there is no mark or icon: `'blank'` keeps the icon's
   * 16 pt place empty instead of a chevron; `'none'` omits the leading slot.
   */
  leading?: 'blank' | 'none';
  /** On the desktop, draws a moving mark in the leading slot. */
  mark?: () => JSX.Element;
  terminalInset?: number;
  onPress: () => void;
  children: JSX.Element;
  trailing?: JSX.Element;
}) {
  const leading = computed(() => {
    if (platform.idiom === 'terminal') return props.foldable !== false ? 'chevron' : 'none';
    if (props.mark !== undefined) return 'mark';
    if (props.icon !== undefined) return 'icon';
    if (props.leading === 'none') return 'none';
    if (props.leading === 'blank') return 'blank';
    if (props.foldable !== false) return 'chevron';
    // Nested rows can align their labels with foldable siblings.
    return props.reserveChevron !== false ? 'blank' : 'none';
  });
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        minWidth: 0,
        marginHorizontal: platform.idiom === 'terminal' ? 0 : -8,
      }}
    >
      <Button
        accessibilityLabel={props.label}
        tooltip={props.tooltip === undefined ? undefined : textTooltip(() => props.tooltip)}
        disabled={props.foldable === false}
        selected={props.open}
        onPress={props.onPress}
        style={{
          ...controlStyle(),
          paddingHorizontal: disclosureInset(props.terminalInset ?? 0),
          flex: 1,
          minWidth: 0,
          flexDirection: 'row',
          // The row spans its container; the chevron and label start at its edge.
          justifyContent: 'flex-start',
          alignItems: 'center',
          gap: DISCLOSURE_GAP,
        }}
        hoverStyle={quietHoverStyle()}
        activeStyle={quietActiveStyle()}
      >
        <If when={leading() !== 'none'}>
          <View
            style={
              platform.idiom === 'terminal'
                ? { flexShrink: 0 }
                : {
                    width: DISCLOSURE_LEADING_SLOT,
                    height: DISCLOSURE_LEADING_SLOT,
                    flexShrink: 0,
                    alignItems: 'center',
                    justifyContent: 'center',
                  }
            }
          >
            <If when={leading() === 'mark'}>{props.mark?.()}</If>
            <If when={leading() === 'icon'}>
              <View
                style={
                  platform.idiom !== 'terminal' && !isTouchIdiom() && props.iconOffsetY
                    ? { transform: [{ translateY: props.iconOffsetY }] }
                    : undefined
                }
              >
                <Icon name={props.icon!} color={C.secondary} />
              </View>
            </If>
            <If when={leading() === 'chevron'}>
              <DisclosureChevron open={props.open} />
            </If>
          </View>
        </If>
        {props.children}
      </Button>
      {props.trailing}
    </View>
  );
}
export type BrowserHeader = {
  navigationDocked: boolean;
  previewDocked: boolean;
  expanded: boolean;
  hidden: boolean;
  toggle(): void;
  /** Drives the collapsed sidebar's desktop hover-peek. */
  sidebarHover?(entered: boolean, unmounted?: boolean): void;
  /** A pane beside another closes from its header instead of toggling the browser. */
  close?(): void;
};
/** Position the toggle from the window controls in every sidebar state. `pin` is set while the
 * sidebar floats on hover, and pressing the toggle docks it there. */
export function SidebarTitleRow(props: {
  toggle(): void;
  pin?: (() => void) | undefined;
  hover?: ((entered: boolean, unmounted?: boolean) => void) | undefined;
}) {
  return (
    <View
      desktop={windowDrag}
      style={{
        height: TITLE_BAR_HEIGHT,
        flexDirection: 'row',
        alignItems: 'center',
        flexShrink: 0,
        // Sits at x=12 inside the sidebar; match the collapsed header at max(16, L) on frame 0
        // without waiting for nsh/base TitleBar's async measure() round-trip.
        paddingLeft: Math.max(4, controlsLeft(true) - 12),
      }}
    >
      <SidebarToggle
        expanded={!props.pin}
        toggle={props.pin ?? props.toggle}
        hover={props.pin ? undefined : props.hover}
      />
    </View>
  );
}

/** Shows or hides the session browser; its icon previews the change on hover. */
export function SidebarToggle(props: {
  menu?: boolean;
  buttonRef?: (node: ViewRef) => void;
  expanded: boolean;
  toggle(): void;
  hover?: ((entered: boolean, unmounted?: boolean) => void) | undefined;
}) {
  const size = () => sidebarToggleSize();
  const label = () =>
    props.expanded ? tr('Collapse session browser') : tr('Expand session browser');
  let hovered = false;
  const setHovered = (entered: boolean) => {
    if (hovered === entered) return;
    hovered = entered;
    props.hover?.(entered);
  };
  // NSH skips onMouseLeave when a hovered node is removed; notify the core so hover state stays true.
  cleanup(() => {
    if (!hovered) return;
    hovered = false;
    props.hover?.(false, true);
  });
  return (
    <Button
      class="group/sidebar-toggle"
      ref={(node) => props.buttonRef?.(node)}
      testID="sidebar-toggle"
      expanded={props.expanded}
      onPress={props.toggle}
      onMouseEnter={props.hover ? () => setHovered(true) : undefined}
      onMouseLeave={props.hover ? () => setHovered(false) : undefined}
      accessibilityLabel={label()}
      tooltip={textTooltip(
        () => (platform.idiom === 'terminal' ? label() : shortcut(label(), sidebarShortcut)),
        'bottom',
      )}
      style={{
        ...controlStyle(),
        borderRadius: radius(CONTROL_RADIUS),
        width: size(),
        minHeight: size(),
        height: size(),
        paddingHorizontal: 0,
        paddingVertical: 0,
        alignItems: 'center',
      }}
      hoverStyle={
        platform.idiom === 'terminal' ? { backgroundColor: C.surface } : controlHoverStyle()
      }
      activeStyle={quietActiveStyle()}
      focusStyle={platform.idiom === 'terminal' ? { backgroundColor: C.raised } : undefined}
    >
      <View
        accessibilityElementsHidden
        style={[{ width: 18, height: 18 }, { pointerEvents: 'none' }]}
      >
        <View class="group-hover/sidebar-toggle:opacity-0">
          <Icon
            name={props.menu && props.expanded ? 'close' : 'sidebar'}
            size={18}
            color={platform.idiom === 'terminal' ? C.secondary : C.muted}
          />
        </View>
        <View
          class="opacity-0 group-hover/sidebar-toggle:opacity-100"
          style={{ position: 'absolute', left: 0, top: 0 }}
        >
          <Icon
            name={
              props.menu && props.expanded
                ? 'close'
                : props.expanded
                  ? 'sidebarCollapse'
                  : 'sidebarExpand'
            }
            size={18}
            color={platform.idiom === 'terminal' ? C.secondary : C.muted}
          />
        </View>
      </View>
    </Button>
  );
}

export function ViewSegmentGroup(props: {
  children: JSX.Element;
  accessibilityLabel?: string;
  style?: ViewStyle;
}) {
  const terminal = platform.idiom === 'terminal';
  return (
    <Tabs
      orientation="horizontal"
      accessibilityLabel={props.accessibilityLabel}
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 2,
        padding: 2,
        borderRadius: terminal ? radius(8) : controlWellRadius(radius(PILL), 2),
        backgroundColor: terminal ? C.background : ink(0.055),
        ...props.style,
      }}
      indicatorStyle={{
        top: 2,
        bottom: 2,
        ...segmentedThumbStyle(),
        borderRadius: radius(PILL),
      }}
    >
      {props.children}
    </Tabs>
  );
}

export function ViewSegment(props: {
  testID?: string;
  label: string;
  selected: boolean;
  disabled?: boolean;
  onPress: () => void;
  style?: ViewStyle;
  textStyle?: TextStyle;
}) {
  const terminal = platform.idiom === 'terminal';
  return (
    <Tab
      testID={props.testID}
      accessibilityLabel={props.label}
      selected={props.selected}
      disabled={props.disabled}
      onPress={props.onPress}
      hoverStyle={props.selected ? undefined : quietHoverStyle()}
      activeStyle={props.selected ? undefined : quietActiveStyle()}
      focusVisibleStyle={
        terminal && props.selected ? { backgroundColor: C.pressed } : quietFocusStyle()
      }
      disabledStyle={controlDisabledStyle}
      style={{
        borderRadius: terminal ? radius(6) : radius(PILL),
        justifyContent: 'center',
        backgroundColor: terminal && props.selected ? C.raised : 'transparent',
        ...interactiveTransition(),
        ...(props.style ?? { height: 24, paddingHorizontal: 9 }),
      }}
    >
      <Text
        style={{
          color: terminal && props.disabled ? C.muted : props.selected ? C.text : C.secondary,
          ...(props.textStyle ?? {
            fontSize: 12,
            lineHeight: 16,
            fontWeight: props.selected ? fontWeights.medium : fontWeights.regular,
            ...(terminal ? {} : { transform: [{ translateY: -0.5 }] }),
          }),
        }}
      >
        {props.label}
      </Text>
    </Tab>
  );
}

export function PanelToggle(props: {
  testID: string;
  open: boolean;
  toggle(): void;
  filesOpener?(node: ViewRef): void;
  size: number;
  label: string;
  hint?: string;
  dot?: boolean;
}) {
  return (
    <Button
      class="group/stage-toggle"
      ref={(node) => props.filesOpener?.(node)}
      testID={props.testID}
      expanded={props.open}
      accessibilityLabel={props.label}
      tooltip={textTooltip(() => props.hint ?? props.label, 'bottom')}
      selected={props.open}
      onPress={props.toggle}
      style={{
        ...controlStyle(),
        width: props.size,
        height: props.size,
        minHeight: props.size,
        flexShrink: 0,
        paddingHorizontal: 0,
        paddingVertical: 0,
        alignItems: 'center',
        borderRadius: radius(CONTROL_RADIUS),
        backgroundColor: props.open ? C.card : 'transparent',
        ...(props.open ? { borderWidth: lineWidth(), borderColor: C.lineSoft } : {}),
      }}
      hoverStyle={props.open ? { backgroundColor: layered(C.card, 'hover') } : quietHoverStyle()}
      activeStyle={props.open ? { backgroundColor: layered(C.card, 'press') } : quietActiveStyle()}
    >
      <View
        accessibilityElementsHidden
        style={[
          { width: 18, height: 18, transform: isRtlLayout() ? [{ scaleX: -1 }] : [] },
          { pointerEvents: 'none' },
        ]}
      >
        <View class="group-hover/stage-toggle:opacity-0">
          <Icon
            name="panelRight"
            size={18}
            color={props.open ? C.text : C.muted}
            filled={props.open}
          />
        </View>
        <View
          class="opacity-0 group-hover/stage-toggle:opacity-100"
          style={{ position: 'absolute', left: 0, top: 0 }}
        >
          <Icon
            name={props.open ? 'panelRightClose' : 'panelRightOpen'}
            size={18}
            color={props.open ? C.text : C.muted}
            filled={props.open}
          />
        </View>
      </View>
      <If when={props.dot}>
        <View
          testID="baka-panel-dot"
          style={{
            position: 'absolute',
            end: 3,
            top: 3,
            width: 6,
            height: 6,
            borderRadius: 3,
            backgroundColor: C.accent,
            pointerEvents: 'none',
          }}
        />
      </If>
    </Button>
  );
}

// The main pane and the conversation plugin are compiled as separate UI bundles.
type BakaNavigation = {
  board(): JSX.Element;
  ownsDiscovery(): boolean;
  work: BakaWorkbench;
  canOpenBeside(ref: ScopedSessionRef): boolean;
  needsYou(): boolean;
  showSidebar(): void;
};
const bakaNavigationKey = Symbol.for('maka.workbench.bakaNavigation');
const sharedNavigation = globalThis as {
  [bakaNavigationKey]?: ReturnType<typeof context<BakaNavigation | null>>;
};
export const useBakaNavigation = (sharedNavigation[bakaNavigationKey] ??=
  context<BakaNavigation | null>(null));
export const BakaNavigationProvider = useBakaNavigation.Provider;

/**
 * A pane's header. On the desktop it is the content panel's first row, 32
 * points high, so with the panel's top inset its center line is the window
 * controls' (`TITLE_BAR_HEIGHT`).
 */
export function Header(props: {
  title: string;
  /** Replaces the plain title text when a conversation shows a breadcrumb switcher. */
  titleSlot?: JSX.Element;
  backToChat?(): void;
  subtitle?: string;
  workspace?: string;
  /** The command palette, which the terminal's header opens; the desktop's is in the menu bar. */
  commands(): void;
  browser: BrowserHeader;
  files?(): void;
  toggleFiles?(): void;
  filesOpen?: boolean;
  filesOpener?(node: ViewRef): void;
  changes?(): void;
  role?: { name: string; open(): void };
  /** Toggles the right-hand session context inspector card (left of Chat / Trajectory). */
  inspector?: { open: boolean; toggle(): void };
  /** Proactively opens or closes the right-hand workspace stage pane. */
  stage?: { open: boolean; toggle(): void };
  /** Extra controls for this conversation, before the header's view switcher. */
  actions?: JSX.Element;
  views?: JSX.Element;
  /** Extra MenuItem entries folded into the narrow-viewport overflow menu. */
  overflowItems?: JSX.Element;
}) {
  const bakaNavigation = useBakaNavigation();
  const work = bakaNavigation?.work;
  const taskView = () => !props.browser.close && work?.active();
  const task = computed(() => {
    const ref = work?.selected();
    return ref && taskView() ? work!.itemFor(ref) : undefined;
  });
  const desktop = platform.idiom !== 'terminal';
  const narrow = signal(false);
  const toolsWidth = signal(0);
  const largeControls = () => isTouchIdiom() || windowSize().width < 640;
  const iconStyle = (size = largeControls() ? 36 : 28) => ({
    ...controlStyle(),
    width: size,
    height: size,
    minHeight: size,
    flexShrink: 0,
    paddingHorizontal: 0,
    paddingVertical: 0,
    alignItems: 'center' as const,
  });
  const titleStyle = () => ({
    ...(narrow() || !desktop ? { flex: 1 } : {}),
    flexShrink: 1,
    minWidth: 0,
    overflow: 'hidden' as const,
  });
  const hasOverflow = () =>
    Boolean(
      props.files ||
        props.role ||
        props.inspector !== undefined ||
        props.overflowItems !== undefined,
    );
  const workspaceName = () => {
    const path = props.workspace;
    if (!path) return tr('Files');
    return (
      path
        .split(path.startsWith('/') ? '/' : /[\\/]/)
        .filter(Boolean)
        .at(-1) || path
    );
  };
  const toggle = () => !desktop && headerShowsSidebarToggle(props.browser);
  const bar = (
    <View
      onLayout={({ bounds }) => narrow.set(desktop && bounds.size.width < 640)}
      accessibilityElementsHidden={props.browser.hidden}
      desktop={inlineTitleBar ? windowDrag : undefined}
      style={{
        opacity: props.browser.hidden ? 0 : 1,
        flexDirection: 'row',
        alignItems: 'center',
        paddingLeft: 16,
        paddingRight: desktop ? 8 : 16,
        ...headerInsets(
          !props.browser.navigationDocked && !props.browser.close,
          !props.browser.previewDocked,
        ),
        height: desktop
          ? largeControls()
            ? 44
            : topChromeBar
              ? PANEL_HEADER_HEIGHT
              : 32
          : compact()
            ? 32
            : 48,
        gap: desktop ? 4 : 8,
        borderBottomWidth: desktop ? 0 : 1,
        borderBottomColor: C.line,
        pointerEvents: props.browser.hidden ? 'none' : 'auto',
      }}
    >
      <If when={toggle()}>
        <SidebarToggle
          expanded={props.browser.expanded}
          toggle={props.browser.toggle}
          hover={props.browser.sidebarHover}
        />
      </If>
      <If when={!desktop}>
        <Button
          onPress={props.commands}
          accessibilityLabel={tr('Open commands')}
          tooltip={textTooltip(() => shortcut(tr('Commands'), 'mod+p'), 'bottom')}
          style={{ ...controlStyle(), width: 32, paddingHorizontal: 8, alignItems: 'center' }}
          hoverStyle={{ backgroundColor: C.surface }}
          focusStyle={{ backgroundColor: C.raised }}
          activeStyle={{ backgroundColor: C.pressed }}
        >
          <Icon name="command" color={C.secondary} />
        </Button>
      </If>
      <If when={desktop && props.backToChat}>
        <Button
          accessibilityLabel={tr('Back to chat')}
          onPress={() => props.backToChat!()}
          style={{ ...headerControlStyle(), flexDirection: 'row', gap: 4, alignItems: 'center' }}
        >
          <Icon name="back" size={16} color={C.secondary} />
          <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Back to chat')}</Text>
        </Button>
      </If>
      <If
        when={desktop && !props.backToChat && taskView() && (work!.selected() === null || task())}
      >
        <Button
          accessibilityLabel={tr('Back to Baka')}
          tooltip={textTooltip(() => tr('Back to Baka'), 'bottom')}
          disabled={!work!.online(work!.managerRootId())}
          onPress={() => work!.openBaka()}
          style={{
            ...iconStyle(),
            width: 'auto',
            flexDirection: 'row',
            paddingHorizontal: 6,
            gap: 4,
          }}
          focusStyle={quietFocusStyle()}
          hoverStyle={quietHoverStyle()}
          activeStyle={quietActiveStyle()}
        >
          <Icon name="back" size={16} color={C.secondary} />
          <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('Baka')}</Text>
        </Button>
      </If>
      <If
        when={!task() && Boolean(props.titleSlot)}
        else={
          <Text
            style={[
              {
                ...titleStyle(),
                color: C.text,
                fontWeight: desktop ? fontWeights.semibold : fontWeights.medium,
              },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {task()?.title ??
              (taskView() && work!.selected() === null ? tr('New task') : props.title)}
          </Text>
        }
      >
        <View style={titleStyle()}>{props.titleSlot}</View>
      </If>
      <If when={Boolean(props.subtitle) && !narrow()}>
        <Text
          style={[
            {
              ...captionTextStyle,
              color: C.muted,
              flexShrink: 2,
              minWidth: 0,
              marginLeft: 6,
            },
            { numberOfLines: 1, textOverflow: 'ellipsis' },
          ]}
        >
          {props.subtitle}
        </Text>
      </If>
      <If when={!narrow() && props.files && (!desktop || Boolean(props.workspace))}>
        <Button
          accessibilityLabel={tr('Browse workspace files')}
          tooltip={textTooltip(() => props.workspace || tr('Browse workspace files'), 'bottom')}
          selected={Boolean(props.filesOpen)}
          ref={(node) => {
            if (!props.stage || props.browser.close) props.filesOpener?.(node);
          }}
          onPress={props.toggleFiles ?? props.files}
          style={{
            ...headerControlStyle(),
            ...(desktop
              ? {
                  minHeight: 24,
                  height: 24,
                  paddingHorizontal: 7,
                  borderRadius: radius(8),
                  backgroundColor: props.filesOpen ? stateLayer('selected') : 'transparent',
                  borderWidth: 0,
                }
              : props.filesOpen
                ? { backgroundColor: stateLayer('selected') }
                : {}),
            flexDirection: 'row',
            alignItems: 'center',
            gap: desktop ? 5 : 8,
            maxWidth: desktop ? 180 : 240,
            minWidth: desktop ? 30 : 0,
            ...(desktop ? { overflow: 'hidden' as const } : {}),
            flexShrink: desktop ? 2 : 1,
          }}
          hoverStyle={
            desktop
              ? { backgroundColor: props.filesOpen ? stateLayer('selected') : stateLayer('hover') }
              : { backgroundColor: C.surface }
          }
          activeStyle={desktop ? { backgroundColor: stateLayer('press') } : quietActiveStyle()}
          focusStyle={desktop ? quietFocusStyle() : { backgroundColor: C.raised }}
        >
          <Icon
            name="folder"
            color={props.filesOpen ? C.text : desktop ? C.muted : C.secondary}
            size={desktop ? 13 : 16}
          />
          <Text
            style={[
              {
                fontSize: desktop ? fontSizes.small : fontSizes.secondary,
                lineHeight: 16,
                color: props.filesOpen ? C.text : C.secondary,
                minWidth: 0,
                flexShrink: 1,
              },
              singleLineText,
            ]}
          >
            {workspaceName()}
          </Text>
        </Button>
      </If>
      <If when={!narrow() && props.role}>
        <Button
          accessibilityLabel={tr('Applied role')}
          tooltip={textTooltip(() => `${tr('Applied role')}: ${props.role!.name}`, 'bottom')}
          onPress={() => props.role?.open()}
          style={{
            ...headerControlStyle(),
            flexDirection: 'row',
            alignItems: 'center',
            gap: desktop ? 4 : 6,
            maxWidth: 200,
            minWidth: 0,
            overflow: 'hidden',
            flexShrink: 2,
          }}
          hoverStyle={desktop ? quietHoverStyle() : { backgroundColor: C.surface }}
          activeStyle={quietActiveStyle()}
          focusStyle={desktop ? undefined : { backgroundColor: C.raised }}
        >
          <Icon name="bot" color={desktop ? C.muted : C.secondary} size={desktop ? 14 : 16} />
          <Text
            style={[
              {
                ...captionTextStyle,
                color: desktop ? C.muted : C.secondary,
                minWidth: 0,
                flexShrink: 1,
              },
              singleLineText,
            ]}
          >
            {props.role!.name}
          </Text>
        </Button>
      </If>
      <If when={desktop && !narrow()}>
        <View style={{ flex: 1 }} />
      </If>
      <If when={desktop && !props.browser.close}>{bakaNavigation?.board()}</If>
      <If when={taskView() && work!.draftRootId()}>
        <BakaComputer work={work!} rootId={work!.draftRootId()!} />
      </If>
      <If when={task()}>
        <BakaTaskActions work={work!} item={() => task()!} />
      </If>
      <If when={!task() && Boolean(props.actions)}>
        <View style={{ minWidth: 0, flexShrink: 1, overflow: 'hidden' }}>{props.actions}</View>
      </If>
      {/* Newly mounted controls start at their final frame in NSH. Anchor them to the moving toggle. */}
      <View style={{ width: 0, marginStart: toolsWidth(), alignSelf: 'stretch' }}>
        <View
          onLayout={({ bounds }) => toolsWidth.set(bounds.size.width)}
          style={{
            position: 'absolute',
            end: 0,
            top: 0,
            bottom: 0,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 4,
          }}
        >
          <If when={narrow() && hasOverflow()}>
            <Menu
              offset={6}
              margin={8}
              {...dropdownMotionProps('bottom', 'end')}
              popupStyle={{ ...floatingStyle(), minWidth: 180 }}
              trigger={
                <Button
                  accessibilityLabel={tr('More')}
                  style={iconStyle()}
                  hoverStyle={quietHoverStyle()}
                  activeStyle={quietActiveStyle()}
                >
                  <Icon name="more" size={16} color={C.secondary} />
                </Button>
              }
            >
              {props.overflowItems}
              <If when={props.files && Boolean(props.workspace)}>
                <MenuItem
                  accessibilityLabel={tr('Browse workspace files')}
                  onSelect={() => props.files?.()}
                  style={menuRowStyle()}
                  hoverStyle={menuRowHoverStyle()}
                  focusStyle={menuRowHoverStyle()}
                >
                  <Text style={{ ...captionTextStyle, color: C.text }}>
                    {tr('Browse workspace files')}
                  </Text>
                </MenuItem>
              </If>
              <If when={props.role}>
                <MenuItem
                  accessibilityLabel={tr('Applied role')}
                  onSelect={() => props.role?.open()}
                  style={menuRowStyle()}
                  hoverStyle={menuRowHoverStyle()}
                  focusStyle={menuRowHoverStyle()}
                >
                  <Text style={{ ...captionTextStyle, color: C.text }}>
                    {tr('Applied role') + ': ' + props.role!.name}
                  </Text>
                </MenuItem>
              </If>
              <If when={props.inspector !== undefined}>
                <MenuItem
                  accessibilityLabel={tr('Toggle session details')}
                  onSelect={() => props.inspector?.toggle()}
                  style={menuRowStyle()}
                  hoverStyle={menuRowHoverStyle()}
                  focusStyle={menuRowHoverStyle()}
                >
                  <Text style={{ ...captionTextStyle, color: C.text }}>
                    {tr('Toggle session details')}
                  </Text>
                </MenuItem>
              </If>
            </Menu>
          </If>
          <If when={desktop && !narrow() && props.inspector !== undefined}>
            <Button
              accessibilityLabel={tr('Toggle session details')}
              tooltip={textTooltip(() => tr('Toggle session details'), 'bottom')}
              selected={props.inspector!.open}
              onPress={props.inspector!.toggle}
              style={{
                ...iconStyle(28),
                borderRadius: radius(8),
                backgroundColor: props.inspector!.open ? C.card : 'transparent',
                ...(props.inspector!.open
                  ? { borderWidth: lineWidth(), borderColor: C.lineSoft }
                  : {}),
              }}
              hoverStyle={
                props.inspector!.open
                  ? { backgroundColor: layered(C.card, 'hover') }
                  : quietHoverStyle()
              }
              activeStyle={
                props.inspector!.open
                  ? { backgroundColor: layered(C.card, 'press') }
                  : quietActiveStyle()
              }
            >
              <Icon
                name="inspector"
                size={15}
                color={props.inspector!.open ? C.text : C.muted}
                filled={props.inspector!.open}
              />
            </Button>
          </If>
          <If when={!narrow()}>{props.views}</If>
        </View>
      </View>
      <If when={desktop && props.stage !== undefined && !props.browser.close}>
        <PanelToggle
          testID="stage-toggle"
          open={props.stage!.open}
          toggle={props.stage!.toggle}
          filesOpener={props.filesOpener}
          size={Math.min(sidebarToggleSize(), PANEL_HEADER_HEIGHT)}
          label={tr('Toggle workspace pane')}
          hint={shortcut(tr('Toggle workspace pane'), stageShortcut)}
        />
      </If>
      <If when={props.browser.close}>
        <Button
          onPress={props.browser.close}
          accessibilityLabel={tr('Close side pane')}
          tooltip={textTooltip(() => tr('Close side pane'), 'bottom')}
          style={iconStyle(isTouchIdiom() ? 36 : 32)}
          hoverStyle={desktop ? quietHoverStyle() : { backgroundColor: C.surface }}
          activeStyle={quietActiveStyle()}
          focusStyle={desktop ? undefined : { backgroundColor: C.raised }}
        >
          <Icon name="close" color={desktop ? C.muted : C.secondary} />
        </Button>
      </If>
    </View>
  );
  return (
    <>
      {bar}
      <If when={task()}>
        <BakaMemberStrip work={work!} item={() => task()!} />
      </If>
    </>
  );
}
