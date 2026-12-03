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

import { tr } from './locale';
import { Text, View } from 'nsh';
import type { JSX, ViewRef } from 'nsh';
import { Button, TitleBar, Tooltip } from 'nsh/base';
import {
  colorScheme,
  computed,
  keymap,
  LayoutAnimation,
  platform,
  reduceMotion,
  windowSize,
} from 'nsh';
import { Icon } from './Icon';
import {
  controlsLeft,
  controlsRight,
  ownTitleBar,
  PANEL_INSET,
  TITLE_BAR_HEIGHT,
  windowDrag,
} from './chrome';
import { appearance } from './appearance';
import {
  darkBackground,
  lookShadow,
  lookTokens,
  scaledRadius,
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

export function textTooltip(text: () => string | undefined): JSX.Element {
  return (
    <Tooltip disabled={!text()} style={tooltipStyle()}>
      <Text style={tooltipTextStyle()}>{text()}</Text>
    </Tooltip>
  );
}

// The default look: cool, nearly colorless neutrals, ink for the one action a view asks for,
// and the logo's blue only where something is focused, selected or a link.
const DARK = {
  background: '#111418',
  surface: '#181b20',
  raised: '#21252b',
  text: '#eef1f5',
  secondary: '#c3c9d1',
  muted: '#8e97a2',
  accent: '#6cbcf0',
  accentHover: '#9ad3f7',
  /** The accent as text on the window's surfaces (links, a selected item's label). */
  accentText: '#6cbcf0',
  /** Text and icons on an accent fill. */
  onAccent: '#0f1215',
  /** The fill of the one action a view leads with (Send, a dialog's confirm): ink, not a hue. */
  action: '#eef1f5',
  /** `action` hovered or pressed. */
  actionHover: '#d3d9e1',
  /** Text and icons on an `action` fill. */
  onAction: '#12161c',
  /** Maka's own mark: the logo's blue. */
  brand: '#47a3e2',
  warning: '#e7b86b',
  danger: '#f48a8a',
  line: '#2b3037',
  /** The quieter line around what rests on the content panel: a message, a tool's card, the
   * composer's field. `line` stays for frames (the panel's edge, fields, menus). */
  lineSoft: '#252a30',
  /** A fill one step above `raised`: a control pressed or hovered there. Never a look's lines. */
  pressed: '#2b3037',
  /** The sidebar's fill. */
  sidebar: '#0f1215',
  success: '#9bd5a5',
  added: '#1d3326',
  removed: '#3a2428',
  /** Behind a dialog. */
  scrim: '#00000099',
  /** Under what floats: menus and popovers. */
  shadow: '#00000099',
};
const LIGHT: typeof DARK = {
  background: '#ffffff',
  surface: '#f0f3f7',
  raised: '#e7ebf0',
  text: '#12161c',
  secondary: '#3d444e',
  muted: '#5f6772',
  accent: '#1a6aa8',
  accentHover: '#155a90',
  accentText: '#1a6aa8',
  onAccent: '#ffffff',
  action: '#12161c',
  actionHover: '#2d343e',
  onAction: '#ffffff',
  brand: '#47a3e2',
  warning: '#9a5b00',
  danger: '#c43c3c',
  line: '#e1e5eb',
  lineSoft: '#e9ecf0',
  pressed: '#dde2e8',
  sidebar: '#f6f8fa',
  success: '#1f7a3a',
  added: '#e2f3e6',
  removed: '#fbe7e8',
  scrim: '#0c121c40',
  shadow: '#0c121c29',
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
      return value ? scaledRadius(n, shapeValue(value, 'radius')) : n;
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
    /** The shadow under a field, a primary button or a card: a style to spread, empty for none. */
    raisedShadow: () => {
      const shadow = shadowOf(1);
      return shadow ? { boxShadow: shadow } : {};
    },
    /** The shadow under what floats: the look's, farther and wider, or `builtIn` where it has none. */
    floatingShadow: (builtIn: string) => shadowOf(2) ?? builtIn,
  };
}
/** The shape of the look in effect. */
export const { radius, lineWidth, letterSpacing, raisedShadow, floatingShadow } = lookShape(() =>
  appearance.look(),
);
type Tone = keyof typeof DARK;
// The desktop window's regions. The sidebar (`chrome`) sits one step below the content `panel`
// in both appearances, and the panel is framed by a `line`. On the panel, fills mark state: a
// hovered or selected row, inline code, a pressed control (`card`, then `cardRaised`). What rests
// on the panel as a container (a message, a tool's card, the composer's field) is a `sheet`: the
// panel's own fill, set apart by `lineSoft` and a slight lift (`sheetStyle()`), not by a fill.
// What floats (`floating`, its rows' hover `floatingRaised`) sits one step above the panel. The
// dark panel is `surface`, so there each step is one token higher; terminals keep the light steps.
const REGIONS = {
  chrome: ['sidebar', 'sidebar'],
  panel: ['background', 'surface'],
  card: ['surface', 'raised'],
  sheet: ['background', 'surface'],
  cardRaised: ['raised', 'pressed'],
  floating: ['background', 'raised'],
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
        tokens: lookTokens(picked),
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
  title: 17,
  heading: 22,
  display: 28,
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
  lineHeight: 34,
  letterSpacing: -0.6,
  fontWeight: fontWeights.regular,
};
/** A section header in a list or rail (`Projects`, `Pinned`): small, regular and muted, so the
 * rows under it lead. */
export const sectionHeaderTextStyle = () => ({
  fontSize: fontSizes.secondary,
  lineHeight: 20,
  fontWeight: fontWeights.regular,
  color: C.muted,
});
/** A pane's, card's or dialog's title. */
export const titleTextStyle = {
  fontSize: fontSizes.title,
  lineHeight: 24,
  letterSpacing: -0.1,
  fontWeight: fontWeights.semibold,
};
/** How long motion takes: `fast` for press and hover feedback, `base` for what appears or
 * moves in place, `slow` for what crosses the window. */
export const durations = { fast: 150, base: 200, slow: 300 } as const;
/** The one curve the interface moves on: a quick start that settles (ease-out-quart). */
export const easeOut = [0.165, 0.84, 0.44, 1] as const;

// Cells have a fixed 16-point row; native pixels retain the prose leading.
export const bodyTextStyle = {
  fontSize: fontSizes.body,
  lineHeight: platform.idiom === 'terminal' ? 16 : 24,
};
export const chatBodyTextStyle = () =>
  platform.idiom !== 'terminal' && appearance.chatLineSpacing() === 'compact'
    ? { ...bodyTextStyle, lineHeight: 22 }
    : bodyTextStyle;
/** A conversation's text: the body style with the look's letter spacing. */
export const readingTextStyle = () => {
  const spacing = letterSpacing();
  const body = chatBodyTextStyle();
  return spacing ? { ...body, letterSpacing: spacing } : body;
};
export const secondaryTextStyle = {
  fontSize: fontSizes.secondary,
  lineHeight: platform.idiom === 'terminal' ? 16 : 20,
};
export const inputTextStyle = {
  fontSize: fontSizes.body,
  lineHeight: platform.idiom === 'terminal' ? 16 : 20,
};
export const captionTextStyle = { fontSize: fontSizes.secondary, lineHeight: 16 };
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
    minHeight: 32,
    paddingHorizontal: 12,
    paddingVertical: 8,
    borderRadius: radius(8),
    justifyContent: 'center',
  }) as const;
export const composerToolbarIconSize = platform.idiom === 'terminal' ? 16 : 14;
export const composerToolbarChevronSize = platform.idiom === 'terminal' ? 16 : 12;
export const composerIconSlot = {
  width: platform.idiom === 'terminal' ? 32 : 28,
  height: platform.idiom === 'terminal' ? 32 : 28,
  flexShrink: 0,
  alignItems: 'center',
  justifyContent: 'center',
} as const;

export const toolbarControlStyle = () =>
  ({
    ...controlStyle(),
    paddingHorizontal: platform.idiom === 'terminal' ? 12 : 8,
  }) as const;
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
  platform.idiom === 'terminal' ? terminal : 24;
/**
 * A switch or action row among labelled text fields. On the desktop it gets the
 * fields' box, so its inset text lines up with the text typed in them.
 */
export const fieldBoxStyle = () =>
  platform.idiom === 'terminal'
    ? {}
    : { borderWidth: lineWidth(), borderColor: C.line, backgroundColor: C.background };
export const controlHoverStyle = () => ({ backgroundColor: C.raised });
export const controlFocusStyle = () => ({ backgroundColor: C.raised, borderColor: C.accent });
/** Focus for a control that rests on a card: one step above the card. */
export const cardFocusStyle = () => ({ ...controlFocusStyle(), backgroundColor: C.cardRaised });
export const controlDisabledStyle =
  platform.idiom === 'terminal' ? { backgroundColor: C.background } : { opacity: 0.4 };
// Focus styles apply to keyboard focus only, so a ring keeps it apart from hover.
export const quietFocusStyle = () =>
  platform.idiom === 'terminal'
    ? { backgroundColor: C.raised }
    : {
        outlineStyle: 'solid' as const,
        outlineWidth: 2,
        outlineColor: C.accent,
        outlineOffset: -2,
      };
export const quietHoverStyle = () => ({ backgroundColor: C.card });
/** Keyboard focus on an `action` button: a ring outside it in the accent, the fill and its label
 * unchanged, so focus reads apart from hover and never costs the label contrast. */
export const actionFocusStyle = () =>
  platform.idiom === 'terminal'
    ? { backgroundColor: C.actionHover }
    : {
        outlineStyle: 'solid' as const,
        outlineWidth: 2,
        outlineColor: C.accent,
        outlineOffset: 2,
      };
/** The one shadow under what floats (menus, popovers, a floating composer): large, soft and
 * pulled in at its edges so it reads as lift, not as a border. */
export const floatingElevation = () => floatingShadow(`0 12px 32px -6px ${C.shadow}`);
/** A modal dialog's shadow: the floating one, farther. */
export const dialogElevation = () => floatingShadow(`0 24px 56px -12px ${C.shadow}`);
/** The lift under a sheet: a look's own raised shadow, else a short, soft one in a light window
 * and none in a dark one, where the line alone sets a sheet apart. */
export const sheetElevation = () => {
  const shadow = raisedShadow();
  if ('boxShadow' in shadow) return shadow;
  return platform.idiom === 'terminal' || isDark()
    ? {}
    : { boxShadow: `0 1px 2px -1px ${C.shadow}` };
};
/** A container resting on the content panel: a message, a tool's card, a summary. The panel's own
 * fill, a `lineSoft` line and a slight lift; fills are kept for state. */
export const sheetStyle = (corner = 12) => ({
  backgroundColor: C.sheet,
  borderWidth: lineWidth(),
  borderColor: C.lineSoft,
  borderRadius: radius(corner),
  ...sheetElevation(),
});
/** The composer's two rings. The tray, a sidebar-colored band with a soft line, holds what the
 * conversation docks above the field (its details, a warning) and frames the field, which is a
 * sheet with the full `line`. `corner` is the field's radius; the tray's is concentric with it.
 * Terminals draw their own composer. */
export const COMPOSER_TRAY_INSET = 4;
export const composerTrayStyle = (corner: number) =>
  platform.idiom === 'terminal'
    ? {}
    : {
        backgroundColor: C.chrome,
        borderWidth: lineWidth(),
        borderColor: C.lineSoft,
        borderRadius: radius(corner) + COMPOSER_TRAY_INSET,
        padding: COMPOSER_TRAY_INSET - lineWidth(),
        ...sheetElevation(),
      };
export const composerFieldStyle = () => ({
  backgroundColor: C.sheet,
  borderWidth: lineWidth(),
  borderColor: C.line,
});
/** The surface every menu, select, context menu and popover shares. Its inset
 * keeps its rows' radius (8) concentric with its own (12). */
export const floatingStyle = () => ({
  padding: 4,
  minHeight: 0,
  maxWidth: Math.max(0, windowSize().width - 16),
  backgroundColor: C.floating,
  borderWidth: lineWidth(),
  borderColor: C.line,
  borderRadius: radius(12),
  ...(platform.idiom === 'terminal' ? {} : { boxShadow: floatingElevation() }),
});
/** A menu row: a 16-point icon lane at 12 points from the surface's edge, the
 * text lane at 36, and a trailing lane for the check, shortcut or chevron. */
export const menuRowStyle = () => ({
  minHeight: 32,
  paddingHorizontal: 8,
  paddingVertical: 8,
  borderRadius: radius(8),
  flexDirection: 'row' as const,
  alignItems: 'center' as const,
  justifyContent: 'flex-start' as const,
  gap: 8,
});
/** Hover and keyboard focus look alike in a menu: one row is current. */
export const menuRowHoverStyle = () => ({ backgroundColor: C.floatingRaised });
export const menuDetailTextStyle = { fontSize: fontSizes.small, lineHeight: 16 };
export const menuLabelStyle = () => ({
  ...sectionHeaderTextStyle(),
  paddingHorizontal: 8,
  paddingTop: 8,
  paddingBottom: 4,
});
export const menuSeparatorStyle = () => ({
  height: 1,
  backgroundColor: C.line,
  marginVertical: 4,
  marginHorizontal: 8,
});
export const quietActiveStyle = () => ({ backgroundColor: C.cardRaised });

export function IconButton(props: {
  compact?: boolean;
  label: string;
  tooltip?: string;
  icon: Parameters<typeof Icon>[0]['name'];
  selected?: boolean;
  disabled?: boolean;
  onPressDown?: () => void;
  onPressUp?: () => void;
  onPress: () => void;
}) {
  return (
    <Button
      accessibilityLabel={props.label}
      tooltip={textTooltip(() => props.tooltip ?? props.label)}
      selected={props.selected}
      disabled={props.disabled}
      onPressDown={props.onPressDown}
      onPressUp={props.onPressUp}
      onPress={props.onPress}
      style={{
        ...controlStyle(),
        width: props.compact ? 24 : 32,
        minHeight: props.compact ? 24 : 32,
        paddingVertical: props.compact ? 4 : 8,
        paddingHorizontal: props.compact ? 4 : 8,
        alignItems: 'center',
        flexShrink: 0,
      }}
      hoverStyle={quietHoverStyle()}
      activeStyle={quietActiveStyle()}
      focusStyle={quietFocusStyle()}
      disabledStyle={controlDisabledStyle}
    >
      <Icon
        name={props.icon}
        color={props.selected ? C.accentText : C.muted}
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
      duration: durations.base,
      update: { type: 'bezier', bezier: [...easeOut] },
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
          transitionProperty: 'transform',
          transitionDuration: 150,
          transitionTimingFunction: 'ease-out',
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
          gap: 8,
        }}
        hoverStyle={quietHoverStyle()}
        activeStyle={quietActiveStyle()}
        focusStyle={quietFocusStyle()}
      >
        <If when={leading() === 'mark'}>{props.mark?.()}</If>
        <If when={leading() === 'icon'}>
          <Icon name={props.icon!} color={C.muted} />
        </If>
        <If when={leading() === 'chevron'}>
          <DisclosureChevron open={props.open} />
        </If>
        <If when={leading() === 'blank'}>
          <View style={{ width: 16, height: 16 }} />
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
  sidebarHover?(inside: boolean): void;
  /** A pane beside another closes from its header instead of toggling the browser. */
  close?(): void;
};
/** Position the toggle from the window controls in every sidebar state. */
export function SidebarTitleRow(props: {
  toggle(): void;
  pin?: (() => void) | undefined;
  suppressHover?: (() => void) | undefined;
}) {
  let underPointer = false;
  return (
    <TitleBar style={{ height: TITLE_BAR_HEIGHT }}>
      {/* TitleBar sits at x=12 inside the sidebar and clears L; match the collapsed header at max(16, L). */}
      <View style={{ paddingLeft: Math.max(0, 16 - Math.max(12, controlsLeft(true))) }}>
        <SidebarToggle
          expanded={!props.pin}
          hover={(inside) => {
            underPointer = inside;
          }}
          toggle={() => {
            if (props.pin) return props.pin();
            if (underPointer) props.suppressHover?.();
            props.toggle();
          }}
        />
      </View>
    </TitleBar>
  );
}

/** Shows or hides the session browser; its icon previews the change on hover. */
export function SidebarToggle(props: {
  expanded: boolean;
  toggle(): void;
  hover?(inside: boolean): void;
}) {
  const label = () =>
    props.expanded ? tr('Collapse session browser') : tr('Expand session browser');
  return (
    <View onMouseEnter={() => props.hover?.(true)} onMouseLeave={() => props.hover?.(false)}>
      <Button
        class="group/sidebar-toggle"
        onPress={props.toggle}
        accessibilityLabel={label()}
        tooltip={textTooltip(label)}
        selected={props.expanded}
        style={{ ...controlStyle(), width: 32, paddingHorizontal: 8, alignItems: 'center' }}
        hoverStyle={
          platform.idiom === 'terminal' ? { backgroundColor: C.surface } : controlHoverStyle()
        }
        focusStyle={
          platform.idiom === 'terminal' ? { backgroundColor: C.raised } : quietFocusStyle()
        }
      >
        <View
          accessibilityElementsHidden
          style={[{ width: 16, height: 16 }, { pointerEvents: 'none' }]}
        >
          <View class="group-hover/sidebar-toggle:opacity-0">
            <Icon name="sidebar" color={platform.idiom === 'terminal' ? C.secondary : C.muted} />
          </View>
          <View
            class="opacity-0 group-hover/sidebar-toggle:opacity-100"
            style={{ position: 'absolute', left: 0, top: 0 }}
          >
            <Icon
              name={props.expanded ? 'sidebarCollapse' : 'sidebarExpand'}
              color={platform.idiom === 'terminal' ? C.secondary : C.muted}
            />
          </View>
        </View>
      </Button>
    </View>
  );
}

/** One segment of a pane's views in its header: a compact segmented control. */
export function ViewSegment(props: { label: string; selected: boolean; onPress: () => void }) {
  return (
    <Button
      role="tab"
      accessibilityLabel={props.label}
      selected={props.selected}
      onPress={props.onPress}
      style={{
        height: 28,
        paddingHorizontal: 8,
        borderRadius: radius(8),
        justifyContent: 'center',
        backgroundColor: props.selected ? C.card : 'transparent',
      }}
      hoverStyle={quietHoverStyle()}
      activeStyle={quietActiveStyle()}
      focusStyle={quietFocusStyle()}
    >
      <Text
        style={{
          ...captionTextStyle,
          color: props.selected ? C.text : C.secondary,
          fontWeight: props.selected ? fontWeights.medium : undefined,
        }}
      >
        {props.label}
      </Text>
    </Button>
  );
}

/**
 * A pane's header. On the desktop it is the content panel's first row, 32
 * points high, so with the panel's top inset its center line is the window
 * controls' (`TITLE_BAR_HEIGHT`).
 */
export function Header(props: {
  title: string;
  /** Replaces the plain title text when a conversation shows a breadcrumb switcher. */
  titleSlot?: JSX.Element;
  subtitle?: string;
  workspace?: string;
  /** The command palette, which the terminal's header opens; the desktop's is in the menu bar. */
  commands(): void;
  browser: BrowserHeader;
  files?(): void;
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
}) {
  const desktop = platform.idiom !== 'terminal';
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
  // The docked sidebar's title bar row holds the desktop's toggle.
  const toggle = () =>
    !props.browser.close && !(desktop && ownTitleBar && props.browser.navigationDocked);
  // The desktop's panel is inset from the window's edges, so window controls
  // over it need only what reaches past that inset.
  const paddingLeft = () =>
    !desktop
      ? 16 + controlsLeft(!props.browser.navigationDocked)
      : toggle()
        ? Math.max(8, controlsLeft(!props.browser.navigationDocked) - PANEL_INSET)
        : 16;
  const paddingRight = () =>
    desktop
      ? Math.max(8, controlsRight(!props.browser.previewDocked) - PANEL_INSET)
      : 16 + controlsRight(!props.browser.previewDocked);
  return (
    <View
      accessibilityElementsHidden={props.browser.hidden}
      desktop={windowDrag}
      style={{
        opacity: props.browser.hidden ? 0 : 1,
        flexDirection: 'row',
        alignItems: 'center',
        paddingLeft: paddingLeft(),
        paddingRight: paddingRight(),
        height: desktop ? 32 : ownTitleBar ? TITLE_BAR_HEIGHT : compact() ? 32 : 48,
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
          hover={props.browser.expanded ? undefined : props.browser.sidebarHover}
        />
      </If>
      <If when={!desktop}>
        <Button
          onPress={props.commands}
          accessibilityLabel={tr('Open commands')}
          tooltip={textTooltip(() => shortcut(tr('Commands'), 'mod+p'))}
          style={{ ...controlStyle(), width: 32, paddingHorizontal: 8, alignItems: 'center' }}
          hoverStyle={{ backgroundColor: C.surface }}
          focusStyle={{ backgroundColor: C.raised }}
          activeStyle={{ backgroundColor: C.pressed }}
        >
          <Icon name="command" color={C.secondary} />
        </Button>
      </If>
      <If
        when={Boolean(props.titleSlot)}
        else={
          <Text
            style={[
              desktop
                ? { color: C.text, flexShrink: 1, minWidth: 0, fontWeight: fontWeights.semibold }
                : { color: C.text, flex: 1, minWidth: 0, fontWeight: fontWeights.medium },
              { numberOfLines: 1 },
            ]}
          >
            {props.title}
          </Text>
        }
      >
        {props.titleSlot}
      </If>
      <If when={Boolean(props.subtitle)}>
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
      <If when={props.files && (!desktop || Boolean(props.workspace))}>
        <Button
          accessibilityLabel={tr('Browse workspace files')}
          tooltip={textTooltip(() => props.workspace || tr('Browse workspace files'))}
          ref={props.filesOpener}
          onPress={props.files}
          style={{
            ...toolbarControlStyle(),
            ...(desktop ? { minHeight: 28, height: 28, paddingVertical: 0 } : {}),
            flexDirection: 'row',
            alignItems: 'center',
            gap: desktop ? 4 : 8,
            maxWidth: desktop ? 180 : 240,
            minWidth: desktop ? 30 : 0,
            ...(desktop ? { overflow: 'hidden' as const } : {}),
            flexShrink: desktop ? 2 : 1,
          }}
          hoverStyle={desktop ? quietHoverStyle() : { backgroundColor: C.surface }}
          activeStyle={desktop ? quietActiveStyle() : undefined}
          focusStyle={desktop ? quietFocusStyle() : { backgroundColor: C.raised }}
        >
          <Icon name="folder" color={desktop ? C.muted : C.secondary} size={desktop ? 14 : 16} />
          <Text
            style={[
              {
                ...captionTextStyle,
                color: desktop ? C.muted : C.secondary,
                minWidth: 0,
                flexShrink: 1,
              },
              { numberOfLines: 1 },
            ]}
          >
            {workspaceName()}
          </Text>
        </Button>
      </If>
      <If when={props.role}>
        <Button
          accessibilityLabel={tr('Applied role')}
          tooltip={textTooltip(() => `${tr('Applied role')}: ${props.role!.name}`)}
          onPress={() => props.role?.open()}
          style={{
            ...toolbarControlStyle(),
            ...(desktop ? { minHeight: 28, height: 28, paddingVertical: 0 } : {}),
            flexDirection: 'row',
            alignItems: 'center',
            gap: desktop ? 4 : 6,
            maxWidth: 200,
            minWidth: 0,
            flexShrink: 2,
          }}
          hoverStyle={desktop ? quietHoverStyle() : { backgroundColor: C.surface }}
          activeStyle={desktop ? quietActiveStyle() : undefined}
          focusStyle={desktop ? quietFocusStyle() : { backgroundColor: C.raised }}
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
              { numberOfLines: 1 },
            ]}
          >
            {props.role!.name}
          </Text>
        </Button>
      </If>
      <If when={desktop}>
        <View style={{ flex: 1 }} />
      </If>
      {props.actions}
      <If when={desktop && props.inspector !== undefined}>
        <Button
          accessibilityLabel={tr('Toggle session details')}
          tooltip={textTooltip(() => tr('Toggle session details'))}
          selected={props.inspector!.open}
          onPress={props.inspector!.toggle}
          style={{
            ...controlStyle(),
            width: 28,
            minHeight: 28,
            height: 28,
            paddingHorizontal: 0,
            paddingVertical: 0,
            alignItems: 'center',
            backgroundColor: props.inspector!.open ? C.card : 'transparent',
          }}
          hoverStyle={quietHoverStyle()}
          activeStyle={quietActiveStyle()}
          focusStyle={quietFocusStyle()}
        >
          <Icon
            name="inspector"
            size={15}
            color={props.inspector!.open ? C.text : C.muted}
            filled={props.inspector!.open}
          />
        </Button>
      </If>
      {props.views}
      <If when={desktop && props.stage !== undefined && !props.browser.close}>
        <Button
          class="group/stage-toggle"
          accessibilityLabel={tr('Toggle workspace pane')}
          tooltip={textTooltip(() => tr('Toggle workspace pane'))}
          selected={props.stage!.open}
          onPress={props.stage!.toggle}
          style={{
            ...controlStyle(),
            width: 28,
            minHeight: 28,
            height: 28,
            paddingHorizontal: 0,
            paddingVertical: 0,
            alignItems: 'center',
            backgroundColor: props.stage!.open ? C.card : 'transparent',
          }}
          hoverStyle={quietHoverStyle()}
          activeStyle={quietActiveStyle()}
          focusStyle={quietFocusStyle()}
        >
          <View
            accessibilityElementsHidden
            style={[{ width: 15, height: 15 }, { pointerEvents: 'none' }]}
          >
            <View class="group-hover/stage-toggle:opacity-0">
              <Icon
                name="panelRight"
                size={15}
                color={props.stage!.open ? C.text : C.muted}
                filled={props.stage!.open}
              />
            </View>
            <View
              class="opacity-0 group-hover/stage-toggle:opacity-100"
              style={{ position: 'absolute', left: 0, top: 0 }}
            >
              <Icon
                name={props.stage!.open ? 'panelRightClose' : 'panelRightOpen'}
                size={15}
                color={props.stage!.open ? C.text : C.muted}
                filled={props.stage!.open}
              />
            </View>
          </View>
        </Button>
      </If>
      <If when={props.browser.close}>
        <Button
          onPress={props.browser.close}
          accessibilityLabel={tr('Close side pane')}
          tooltip={textTooltip(() => tr('Close side pane'))}
          style={{ ...controlStyle(), width: 32, paddingHorizontal: 8, alignItems: 'center' }}
          hoverStyle={desktop ? quietHoverStyle() : { backgroundColor: C.surface }}
          focusStyle={desktop ? quietFocusStyle() : { backgroundColor: C.raised }}
        >
          <Icon name="close" color={desktop ? C.muted : C.secondary} />
        </Button>
      </If>
    </View>
  );
}
