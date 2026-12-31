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
  Canvas,
  cleanup,
  context,
  effect,
  platform,
  reduceMotion,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  windowSize,
  type JSX,
} from 'nsh';
import type { InputRef, ScrollRef, TextStyle, ViewRef, ViewStyle } from 'nsh';
import { Checkbox, Presence, Select, Tab, Tabs } from 'nsh/base';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { ChoiceIndicator } from './ChoiceIndicator';
import { useSettingsReadingPlace } from './SettingsAnchor';
import { Icon } from './Icon';
import { DialogFooter, DialogHeader, hasOpenModalSurface, ModalDialog } from './ModalDialog';
import { sidebarIconSize, sidebarRowHeight } from './chrome';
import { CONTROL_RADIUS } from './sideCardLayout';
import { tr } from './locale';

import {
  alphaHex,
  Button,
  controlWellRadius,
  dropdownMotionConfig,
  FONT_SIZES,
  FONT_WEIGHTS,
  IconButton,
  layeredColor,
  lookRadius,
  lookShadow,
  PILL,
  resolveSegmentedThumbShadow,
  resolveSurfaceStatusForeground,
  SegmentedControl,
  Switch as UiSwitch,
  Tooltip,
  useResolvedTheme,
} from '@maka-agent/ui';

const terminal = platform.idiom === 'terminal';
const touch = platform.idiom === 'phone' || platform.idiom === 'pad';
/** The page's side margin; groups start here. */
export const settingsGutter = terminal ? 0 : 24;
/** Where text starts inside a group; rows and dividers align to it. */
export const settingsInset = terminal ? 0 : 16;
/** Alignment offset shared by page titles, section headers, lede, and notes above/below cards. */
export const settingsHeaderInset = terminal ? 0 : 4;
/** Maximum width of a settings card on desktop; 740 + 24px gutters = 788px column. */
export const settingsContentWidth = 740;
export const settingsColumnWidth = settingsContentWidth + 2 * 24;
/** Wide two-column layout (e.g. ThemeEditor beside preview): 24 + 740 + 32 + 380 + 24. */
export const settingsWideColumnWidth = 1200;
/** Centered reading column used by settings content, headers, callouts, and footers. */
export const settingsColumnStyle = (wide = false) =>
  terminal
    ? ({ width: '100%' } as const)
    : ({
        width: '100%',
        maxWidth: wide ? settingsWideColumnWidth : settingsColumnWidth,
        alignSelf: 'center',
        paddingHorizontal: windowSize().width < 640 ? 12 : settingsGutter,
      } as const);

type SettingsWideContext = (wide: boolean) => void;
// Plugins can bundle their own copy of this module in the shared UI VM.
const wideSlot = Symbol.for('maka.settings.wide-context');
const sharedWide = globalThis as typeof globalThis & {
  [wideSlot]?: ReturnType<typeof context<SettingsWideContext>>;
};
const wideTarget = (sharedWide[wideSlot] ??= context<SettingsWideContext>(() => {}));
export const SettingsWideProvider = wideTarget.Provider;
export function useSettingsWide() {
  return wideTarget();
}
const inset = settingsInset;
const rowBoxStyle = {
  minHeight: terminal ? 16 : 48,
  paddingHorizontal: inset,
  paddingVertical: terminal ? 0 : 8,
} as const;
const rowStyle = {
  ...rowBoxStyle,
  flexDirection: 'row',
  alignItems: 'center',
  gap: 16,
} as const;
const belowRowStyle = {
  ...rowBoxStyle,
  flexDirection: 'column',
  alignItems: 'stretch',
  justifyContent: 'center',
} as const;
const prettyTextClass = terminal ? undefined : 'text-pretty';
const labelStyle = { fontSize: FONT_SIZES.secondary, lineHeight: terminal ? 16 : 19 };
const detailTextStyle = { fontSize: FONT_SIZES.small, lineHeight: terminal ? 16 : 18 };
const descriptionStyle = terminal
  ? { fontSize: FONT_SIZES.secondary, lineHeight: 16 }
  : detailTextStyle;
const captionTextStyle = { fontSize: FONT_SIZES.secondary, lineHeight: terminal ? 16 : 20 };
const inputTextStyle = {
  fontSize: touch ? 16 : FONT_SIZES.body,
  lineHeight: terminal ? 16 : touch ? 22 : 20,
};
const controlLabelStyle: TextStyle = terminal
  ? { fontSize: FONT_SIZES.secondary }
  : {
      fontSize: FONT_SIZES.secondary,
      lineHeight: 18,
      transform: [{ translateY: -0.5 }],
    };
const textGap = terminal ? 0 : 2;

const themeRadius = (n: number) => {
  const theme = useResolvedTheme();
  return theme.terminal ? 0 : lookRadius(theme.look, n);
};
const inputBorderRadius = () => (terminal ? 0 : themeRadius(8));
const themeShadow = (scale: number) => {
  const theme = useResolvedTheme();
  const shadow = theme.terminal ? null : lookShadow(theme.look, theme.dark, scale);
  return shadow ? { boxShadow: shadow } : {};
};
const controlShadow = () => themeShadow(0.5);
const raisedShadow = () => themeShadow(1);
const themeInk = (alpha: number) => `${useResolvedTheme().colors.text}${alphaHex(alpha)}`;
const themeLayered = (fill: string, state: 'hover' | 'press') => {
  const theme = useResolvedTheme();
  if (theme.terminal) return state === 'press' ? theme.colors.pressed : theme.colors.raised;
  return layeredColor(fill, theme.colors.text, state, theme.dark, theme.highContrast);
};
const themeInteractiveTransition = () => {
  const theme = useResolvedTheme();
  return theme.terminal || theme.reducedMotion
    ? {}
    : {
        transition: `colors ${theme.motion.hoverOut}ms ${theme.motion.easeOut}, opacity ${theme.motion.hoverOut}ms ${theme.motion.easeOut}`,
      };
};
const themeQuietFocusStyle = () => {
  const theme = useResolvedTheme();
  return theme.terminal
    ? { backgroundColor: theme.colors.raised }
    : {
        outlineStyle: 'solid' as const,
        outlineWidth: 2,
        outlineColor: theme.states.focusRing,
        outlineOffset: -2,
      };
};
const themeControlFocusStyle = () => {
  const theme = useResolvedTheme();
  return {
    backgroundColor: theme.states.hover,
    borderColor: theme.colors.accent,
  };
};
const themeControlDisabledStyle = () => {
  const theme = useResolvedTheme();
  return theme.terminal ? { backgroundColor: theme.colors.background } : { opacity: 0.5 };
};
const themeSectionHeaderTextStyle = () => {
  const theme = useResolvedTheme();
  return {
    fontSize: theme.typography.fontSizes.small,
    lineHeight: 20,
    fontWeight: FONT_WEIGHTS.medium,
    color: theme.surfaces.panel.foregrounds.muted,
  };
};
const themeFloatingStyle = () => {
  const theme = useResolvedTheme();
  return {
    padding: 4,
    minHeight: 0,
    maxWidth:
      platform.idiom === 'desktop' && platform.os !== 'web'
        ? ('100%' as const)
        : Math.max(0, windowSize().width - 16),
    backgroundColor: theme.surfaces.floating.background,
    borderWidth: theme.geometry.lineWidth,
    borderColor: theme.colors.lineSoft,
    borderRadius: lookRadius(theme.look, 12),
    ...(theme.terminal || !theme.surfaces.floating.boxShadow
      ? {}
      : { boxShadow: theme.surfaces.floating.boxShadow }),
  };
};
const themeMenuRowStyle = () => {
  const theme = useResolvedTheme();
  return {
    minHeight: 32,
    paddingHorizontal: 8,
    paddingVertical: theme.terminal ? 8 : 6,
    borderRadius: lookRadius(theme.look, 8),
    flexDirection: 'row' as const,
    alignItems: 'center' as const,
    justifyContent: 'flex-start' as const,
    gap: 8,
  };
};
const themeSegmentedThumbStyle = () => {
  const theme = useResolvedTheme();
  const shadow = resolveSegmentedThumbShadow(theme);
  return {
    backgroundColor: theme.surfaces.sheet.background,
    ...(shadow ? { boxShadow: shadow } : {}),
    ...(theme.highContrast
      ? { borderWidth: theme.geometry.lineWidth, borderColor: theme.colors.line }
      : {}),
  };
};

/** Tinted container card resting on the panel so controls inside can lift cleanly on top. */
export const settingsSectionCardStyle = () => {
  const theme = useResolvedTheme();
  return terminal
    ? { borderRadius: 0, ...raisedShadow() }
    : {
        backgroundColor: theme.colors.surface,
        borderRadius: lookRadius(theme.look, 12),
      };
};
/** Elevated interactive control fill resting inside a settings card. */
export const settingsControlFill = () => {
  const theme = useResolvedTheme();
  return theme.dark ? theme.colors.raised : theme.surfaces.sheet.background;
};
/** Shared surface framing for selects, steppers, and secondary buttons inside settings cards. */
export const settingsControlSurfaceStyle = () => {
  if (terminal) return {};
  const theme = useResolvedTheme();
  const own = controlShadow();
  return {
    backgroundColor: settingsControlFill(),
    borderWidth: theme.geometry.lineWidth,
    borderColor: theme.highContrast
      ? theme.colors.line
      : theme.dark
        ? theme.colors.lineSoft
        : theme.colors.line,
    ...own,
  };
};
export const settingsControlHoverStyle = () => {
  const theme = useResolvedTheme();
  return terminal
    ? { backgroundColor: theme.colors.pressed }
    : { backgroundColor: themeLayered(settingsControlFill(), 'hover') };
};
export const settingsControlActiveStyle = () => ({
  backgroundColor: themeLayered(settingsControlFill(), 'press'),
});

function SettingsFooter(props: { render: () => JSX.Element | undefined; constrained?: boolean }) {
  const theme = () => useResolvedTheme();
  const content = props.render();
  return (
    <View
      style={{
        borderTopWidth: 1,
        borderTopColor: theme().colors.lineSoft,
      }}
    >
      <View
        style={{
          ...(props.constrained !== false
            ? settingsColumnStyle()
            : { paddingHorizontal: settingsGutter }),
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'flex-end',
          flexWrap: 'wrap',
          gap: 8,
          paddingVertical: terminal ? 0 : 12,
        }}
      >
        {content}
      </View>
    </View>
  );
}

/**
 * A settings page below the panel's title row: its sections scroll, its footer
 * (Save, Cancel) stays in view.
 */
export function SettingsBody(props: {
  children: JSX.Element;
  footer?: JSX.Element;
  footerShown?: boolean;
  /** Disable centering when an outer layout owns the page's column width (e.g. two-column editor). */
  constrained?: boolean;
  ref?: (node: ScrollRef) => void;
  onScroll?: () => void;
  accessibilityLabel?: string;
}) {
  const hasFooter = 'footer' in props;
  const constrain = () => props.constrained !== false;
  const place = untracked(useSettingsReadingPlace);
  return (
    <View style={{ flex: 1, minHeight: 0 }}>
      <Scroll
        ref={props.ref}
        contentOffset={place?.start()}
        onScroll={({ offset }) => {
          place?.keep(offset);
          props.onScroll?.();
        }}
        accessibilityLabel={props.accessibilityLabel}
        style={{ flex: 1, minHeight: 0 }}
      >
        <View
          style={{
            ...(constrain() ? settingsColumnStyle() : { paddingHorizontal: settingsGutter }),
            paddingTop: terminal ? 0 : 8,
            paddingBottom: terminal ? 0 : 40,
            gap: terminal ? 16 : 20,
          }}
        >
          {props.children}
        </View>
      </Scroll>
      <If when={'footerShown' in props ? props.footerShown : hasFooter}>
        <SettingsFooter render={() => props.footer} constrained={constrain()} />
      </If>
    </View>
  );
}

export type SettingsTabItem<K extends string = string> = {
  key: K;
  label: string;
  accessibilityLabel?: string | undefined;
  count?: number | undefined;
  disabled?: boolean | undefined;
};

export type SettingsTabsProps<K extends string = string> = {
  items: readonly SettingsTabItem<K>[];
  value: K | null;
  onChange(key: K): void;
  disabled?: boolean | undefined;
  constrained?: boolean | undefined;
  wide?: boolean | undefined;
  accessibilityLabel?: string | undefined;
};

/** Single-row scrollable page-level tab bar with sliding indicator and keyboard navigation. */
export function SettingsTabs<K extends string = string>(props: SettingsTabsProps<K>) {
  const constrain = () => props.constrained !== false;
  const tabNodes = new Map<string, ViewRef>();
  let alive = true;
  let pendingFocusKey: string | null = null;
  let sawModal = false;
  let scheduledFocusKey: string | null = null;
  cleanup(() => {
    alive = false;
    pendingFocusKey = null;
    sawModal = false;
    scheduledFocusKey = null;
  });

  const revealTab = (key: string) => {
    tabNodes.get(key)?.reveal({
      horizontal: 'nearest',
      vertical: 'nearest',
      animated: !reduceMotion(),
    });
  };

  const scheduleFocus = (key: string) => {
    if (scheduledFocusKey === key) return;
    scheduledFocusKey = key;
    queueMicrotask(() => {
      if (scheduledFocusKey === key) scheduledFocusKey = null;
      if (!alive || untracked(() => props.disabled) || untracked(() => props.value) !== key) {
        return;
      }
      tabNodes.get(key)?.focus();
      revealTab(key);
    });
  };

  const activateTab = (targetKey: K) => {
    if (props.disabled) return;
    const target = props.items.find((item) => item.key === targetKey);
    if (!target || target.disabled) return;
    pendingFocusKey = targetKey;
    sawModal = false;
    props.onChange(targetKey);
    if (untracked(() => props.value) === targetKey) {
      pendingFocusKey = null;
      sawModal = false;
      tabNodes.get(targetKey)?.focus();
      revealTab(targetKey);
      scheduleFocus(targetKey);
      return;
    }
    if (untracked(hasOpenModalSurface)) {
      sawModal = true;
      return;
    }
    queueMicrotask(() => {
      if (
        !alive ||
        pendingFocusKey !== targetKey ||
        untracked(() => props.value) === targetKey ||
        untracked(hasOpenModalSurface)
      ) {
        return;
      }
      pendingFocusKey = null;
      sawModal = false;
    });
  };

  effect(() => {
    const current = props.value;
    const disabled = Boolean(props.disabled);
    const modalOpen = hasOpenModalSurface();
    if (current !== null) revealTab(current);
    if (disabled) {
      pendingFocusKey = null;
      sawModal = false;
      return;
    }
    if (pendingFocusKey === null) return;
    if (current === pendingFocusKey) {
      pendingFocusKey = null;
      sawModal = false;
      scheduleFocus(current);
    } else if (modalOpen) {
      sawModal = true;
    } else if (sawModal) {
      const dismissedKey = pendingFocusKey;
      // createSettingsDiscard().discard() unmounts the dialog before invoking exit()
      // without batch(); defer clearing so a synchronous tab switch right after dismissal
      // still restores focus to the newly activated tab.
      queueMicrotask(() => {
        if (
          !alive ||
          pendingFocusKey !== dismissedKey ||
          untracked(() => props.value) === dismissedKey ||
          untracked(hasOpenModalSurface)
        ) {
          return;
        }
        pendingFocusKey = null;
        sawModal = false;
      });
    }
  });

  const theme = () => useResolvedTheme();
  const tabRadius = () => (terminal ? 0 : lookRadius(theme().look, PILL));
  const tabThumbStyle = () => ({
    top: 3,
    bottom: 3,
    borderRadius: tabRadius(),
    ...themeSegmentedThumbStyle(),
  });

  return (
    <View
      style={{
        ...(constrain()
          ? settingsColumnStyle(Boolean(props.wide))
          : { paddingHorizontal: settingsGutter }),
        paddingBottom: terminal ? 8 : 6,
      }}
    >
      <View
        onFocusOut={() => {
          if (!untracked(hasOpenModalSurface)) {
            pendingFocusKey = null;
            sawModal = false;
          }
        }}
        style={{ position: 'relative' }}
      >
        <Scroll horizontal scrollbar={false} focusable={false} style={{ flexShrink: 0 }}>
          <Tabs
            orientation="horizontal"
            accessibilityLabel={props.accessibilityLabel}
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              alignSelf: 'flex-start',
              gap: terminal ? 8 : 2,
              ...(terminal
                ? {}
                : {
                    padding: 3,
                    borderRadius: controlWellRadius(tabRadius(), 3),
                    backgroundColor: themeInk(0.055),
                  }),
            }}
            indicatorStyle={terminal ? undefined : tabThumbStyle()}
          >
            <Each of={props.items} key={(item) => item.key}>
              {(item) => {
                const active = () => props.value === item().key;
                const itemDisabled = () => Boolean(props.disabled || item().disabled);
                return (
                  <View onFocusIn={() => revealTab(item().key)}>
                    <Tab
                      ref={(node) => {
                        const key = item().key;
                        tabNodes.set(key, node);
                        if (untracked(() => props.value) === key) revealTab(key);
                        cleanup(() => {
                          if (tabNodes.get(key) === node) tabNodes.delete(key);
                        });
                      }}
                      accessibilityLabel={item().accessibilityLabel ?? item().label}
                      disabled={itemDisabled()}
                      selected={active()}
                      onPress={() => activateTab(item().key)}
                      style={{
                        position: 'relative',
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'center',
                        minHeight: terminal ? 16 : touch ? 34 : 26,
                        height: terminal ? undefined : touch ? 34 : 26,
                        paddingHorizontal: terminal ? 4 : 11,
                        paddingVertical: 0,
                        borderRadius: tabRadius(),
                        backgroundColor:
                          terminal && active() ? theme().surfaces.inline.background : 'transparent',
                        ...themeInteractiveTransition(),
                      }}
                      hoverStyle={
                        terminal || active() ? undefined : { backgroundColor: theme().states.hover }
                      }
                      activeStyle={
                        terminal || active() ? undefined : { backgroundColor: theme().states.press }
                      }
                      focusVisibleStyle={
                        terminal && active()
                          ? { backgroundColor: theme().colors.pressed }
                          : themeQuietFocusStyle()
                      }
                      disabledStyle={themeControlDisabledStyle()}
                    >
                      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                        <Text
                          style={[
                            {
                              ...controlLabelStyle,
                              fontWeight: active() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                              color: active()
                                ? theme().surfaces.sheet.foregrounds.text
                                : theme().surfaces.panel.foregrounds.secondary,
                            },
                            { numberOfLines: 1 },
                          ]}
                        >
                          {item().label}
                        </Text>
                        <If when={item().count !== undefined}>
                          <Text
                            style={[
                              {
                                fontSize: theme().typography.fontSizes.caption,
                                lineHeight: terminal ? 16 : 16,
                                fontWeight: FONT_WEIGHTS.medium,
                                color: active()
                                  ? theme().surfaces.sheet.foregrounds.secondary
                                  : theme().surfaces.panel.foregrounds.muted,
                              },
                              { numberOfLines: 1 },
                            ]}
                          >
                            {String(item().count)}
                          </Text>
                        </If>
                      </View>
                    </Tab>
                  </View>
                );
              }}
            </Each>
          </Tabs>
        </Scroll>
      </View>
    </View>
  );
}

/** Text under the title that explains the whole page. */
export function SettingsLede(props: { children: string }) {
  const theme = () => useResolvedTheme();
  return (
    <Text
      class={prettyTextClass}
      style={{
        ...descriptionStyle,
        color: theme().surfaces.panel.foregrounds.muted,
        paddingHorizontal: settingsHeaderInset,
      }}
    >
      {props.children}
    </Text>
  );
}

/** A group of rows on `surface`, optionally named, with an optional note below. */
export function SettingsSection(props: {
  title?: string;
  titleTag?: string;
  subtitle?: string;
  description?: JSX.Element;
  trailing?: JSX.Element;
  note?: string;
  /** The note reports something that went wrong, not how the section works. */
  noteWarns?: boolean;
  children: JSX.Element;
}) {
  return (
    <View style={{ gap: terminal ? 0 : 6 }}>
      <If when={props.title || props.titleTag || props.subtitle || props.trailing}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            flexWrap: 'wrap',
            gap: 8,
            minHeight: terminal ? 16 : 22,
            paddingLeft: settingsHeaderInset,
          }}
        >
          <View
            style={{
              flex: 1,
              minWidth: props.subtitle ? 120 : 0,
              gap: terminal ? 0 : 2,
            }}
          >
            <If when={props.title || props.titleTag}>
              <View style={{ minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <Text
                  style={{
                    ...themeSectionHeaderTextStyle(),
                    lineHeight: terminal ? 16 : 20,
                  }}
                >
                  {props.title ?? ''}
                </Text>
                <If when={props.titleTag}>
                  <View
                    style={{
                      backgroundColor: useResolvedTheme().colors.raised,
                      borderRadius: themeRadius(4),
                      paddingHorizontal: 6,
                      flexShrink: 1,
                    }}
                  >
                    <Text
                      style={[
                        {
                          ...captionTextStyle,
                          color: useResolvedTheme().surfaces.inline.foregrounds.secondary,
                        },
                        { numberOfLines: 1, textOverflow: 'ellipsis' },
                      ]}
                    >
                      {props.titleTag}
                    </Text>
                  </View>
                </If>
              </View>
            </If>
            <If when={props.subtitle}>
              <Text
                class={prettyTextClass}
                style={{
                  ...descriptionStyle,
                  color: useResolvedTheme().surfaces.panel.foregrounds.muted,
                }}
              >
                {props.subtitle}
              </Text>
            </If>
          </View>
          <If when={props.trailing}>
            <View style={{ flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap', gap: 8 }}>
              {props.trailing}
            </View>
          </If>
        </View>
      </If>
      {props.description}
      <View
        style={{
          ...settingsSectionCardStyle(),
          overflow: 'hidden',
        }}
      >
        {/* Every row draws its top hairline at -1 so the first row's line falls outside the clip
            without shifting the first row's vertical padding upward. */}
        <View>{props.children}</View>
      </View>
      <If when={props.note}>
        <Text
          class={prettyTextClass}
          style={{
            ...descriptionStyle,
            color: props.noteWarns
              ? resolveSurfaceStatusForeground(useResolvedTheme(), 'panel', 'warning')
              : useResolvedTheme().surfaces.panel.foregrounds.muted,
            paddingHorizontal: settingsHeaderInset,
          }}
        >
          {props.note}
        </Text>
      </If>
    </View>
  );
}

export function RowLine() {
  const theme = () => useResolvedTheme();
  return (
    <If when={!terminal}>
      <View
        style={[
          {
            position: 'absolute',
            top: -1,
            left: inset,
            right: inset,
            height: 1,
            backgroundColor: theme().colors.lineSoft,
          },
          { pointerEvents: 'none' },
        ]}
      />
    </If>
  );
}

export type SettingsRowProps = {
  label: string;
  description?: string;
  strongLabel?: boolean;
  /** Compact subtext stacked under description beside `trailing`. */
  detail?: JSX.Element;
  /** Full-width content placed under the top header row, aligned with `label`. Layout checks prop-key presence (`'below' in props`), so gate dynamic visibility with `<If>` inside rather than passing `undefined`. */
  below?: JSX.Element;
  /** Something that needs action, in `warning`. */
  status?: string;
  /** Leading icon or glyph. When `below` is used, layout checks prop-key presence (`'leading' in props`), so omit the prop rather than passing `undefined`. */
  leading?: JSX.Element;
  trailing?: JSX.Element;
  tone?: 'muted' | 'danger';
  /** A page below: draws the chevron. */
  opens?: boolean;
  /** Draws the hairline above the row (default true). Pass false when an outer split row owns the line. */
  line?: boolean;
  onPress?: () => void;
  accessibilityLabel?: string;
  disabled?: boolean;
  selected?: boolean;
};

function renderSettingsRow(
  props: Omit<SettingsRowProps, 'onPress' | 'trailing'>,
  trailing: () => JSX.Element | undefined,
  onPress?: () => SettingsRowProps['onPress'],
) {
  const theme = () => useResolvedTheme();
  const clickable = Boolean(onPress?.());
  const hasBelow = 'below' in props;
  const hasLeading = 'leading' in props;
  const passThrough = clickable ? ({ pointerEvents: 'none' } as const) : undefined;
  const labelBlock = () => (
    <View style={[{ flex: 1, minWidth: 0, gap: textGap }, passThrough]}>
      <Text
        style={[
          {
            ...labelStyle,
            fontWeight: props.strongLabel ? FONT_WEIGHTS.medium : undefined,
            color:
              props.tone === 'danger'
                ? resolveSurfaceStatusForeground(theme(), 'group', 'danger')
                : props.tone === 'muted'
                  ? theme().surfaces.group.foregrounds.muted
                  : theme().surfaces.group.foregrounds.text,
          },
          { numberOfLines: 1, textOverflow: 'ellipsis' },
        ]}
      >
        {props.label}
      </Text>
      <If when={props.description}>
        <Text
          class={prettyTextClass}
          style={{ ...descriptionStyle, color: theme().surfaces.group.foregrounds.muted }}
        >
          {props.description}
        </Text>
      </If>
      {props.detail}
    </View>
  );
  const trailingBlock = () => (
    <>
      <If when={props.status}>
        <Text
          style={[
            {
              ...descriptionStyle,
              color: resolveSurfaceStatusForeground(theme(), 'group', 'warning'),
            },
            passThrough,
          ]}
        >
          {props.status}
        </Text>
      </If>
      {trailing()}
      <If when={props.opens}>
        <Icon name="right" size={14} color={theme().surfaces.group.foregrounds.muted} />
      </If>
    </>
  );
  const header = () => (
    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 12, minWidth: 0 }}>
      {labelBlock()}
      {trailingBlock()}
    </View>
  );
  const belowBlock = () => (
    // box-none keeps child tooltips interactive inside clickable rows while clicks bubble to Button.
    <View
      style={[{ minWidth: 0 }, clickable ? ({ pointerEvents: 'box-none' } as const) : undefined]}
    >
      {props.below}
    </View>
  );
  const content = !hasBelow ? (
    <>
      {props.leading}
      {labelBlock()}
      {trailingBlock()}
    </>
  ) : !hasLeading ? (
    <>
      {header()}
      {belowBlock()}
    </>
  ) : (
    <View
      style={{
        display: 'grid',
        gridTemplateColumns: 'max-content minmax(0, 1fr)',
        columnGap: 12,
        rowGap: 0,
      }}
    >
      <View style={[{ alignSelf: 'center' }, passThrough]}>{props.leading}</View>
      {header()}
      {/* Explicit cell keeps column 2 alignment in terminal grids (sequential auto-placement). */}
      <View accessibilityElementsHidden style={{ pointerEvents: 'none' }} />
      {belowBlock()}
    </View>
  );
  return clickable ? (
    <Button
      emphasis="quiet"
      surface="group"
      pressScale="none"
      fullWidth
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      disabled={props.disabled}
      selected={props.selected}
      onPress={
        typeof onPress?.() === 'function'
          ? () => {
              clearDraftFocus();
              onPress?.()?.();
            }
          : onPress?.()
      }
      style={{
        ...(hasBelow ? belowRowStyle : { ...rowStyle, justifyContent: 'flex-start' }),
        backgroundColor: 'transparent',
        borderRadius: 0,
      }}
      focusVisibleStyle={themeQuietFocusStyle()}
      disabledStyle={themeControlDisabledStyle()}
    >
      <If when={props.line !== false}>
        <RowLine />
      </If>
      {content}
    </Button>
  ) : (
    <View style={hasBelow ? belowRowStyle : rowStyle}>
      <If when={props.line !== false}>
        <RowLine />
      </If>
      {content}
    </View>
  );
}

export function SettingsRow(props: SettingsRowProps) {
  return renderSettingsRow(
    props,
    () => props.trailing,
    () => props.onPress,
  );
}

/** A standalone on/off switch control; only the switch itself is interactive. */
export function SettingsSwitchControl(props: {
  accessibilityLabel: string;
  checked: boolean;
  disabled?: boolean;
  onChange(): void;
}) {
  return (
    <UiSwitch
      accessibilityLabel={props.accessibilityLabel}
      checked={props.checked}
      disabled={props.disabled}
      onChange={() => {
        clearDraftFocus();
        props.onChange();
      }}
      hitSlop={terminal ? undefined : 6}
      style={{
        flexShrink: 0,
        cursor: props.disabled || terminal ? undefined : 'pointer',
      }}
      hoverStyle={terminal || props.disabled ? undefined : { opacity: 0.85 }}
      activeStyle={terminal || props.disabled ? undefined : { opacity: 0.72 }}
    />
  );
}

/** An immediate on/off setting: the label and detail stay static while the switch toggles it. */
export function SettingsSwitch(props: {
  label: string;
  description?: string;
  detail?: JSX.Element;
  below?: JSX.Element;
  leading?: JSX.Element;
  tone?: 'muted';
  checked: boolean;
  disabled?: boolean;
  onPress(): void;
  trailing?: JSX.Element;
  status?: string;
  /** Overrides the switch's accessible name when the row label alone is not specific enough. */
  accessibilityLabel?: string;
}) {
  return renderSettingsRow(props, () => (
    <>
      {props.trailing}
      <SettingsSwitchControl
        accessibilityLabel={props.accessibilityLabel ?? props.label}
        checked={props.checked}
        disabled={props.disabled}
        onChange={props.onPress}
      />
    </>
  ));
}

export type SettingsChoice = {
  value: string;
  title: string;
  disabled?: boolean;
  group?: string;
  detail?: string;
};

/** One of several values, chosen from a menu at the row's end. */
export function SettingsSelect(props: {
  label: string;
  description?: string;
  value: string | null;
  choices: SettingsChoice[];
  disabled?: boolean;
  placeholder?: string;
  /** Drawn before the current value, such as a palette swatch. */
  preview?: JSX.Element;
  /** Drawn before each choice in the menu. */
  choicePreview?(value: string): JSX.Element;
  detailBelowLabel?: boolean;
  trailing?: JSX.Element;
  flush?: boolean;
  onOpen?(): void;
  change(value: string): void;
}) {
  const current = () => props.choices.find((choice) => choice.value === props.value);
  const description = () => (props.detailBelowLabel ? current()?.detail : props.description);
  return (
    <View
      style={
        props.flush
          ? { ...rowStyle, paddingHorizontal: 0, paddingVertical: 0, minHeight: terminal ? 16 : 32 }
          : rowStyle
      }
    >
      <If when={!props.flush}>
        <RowLine />
      </If>
      <View style={[{ flex: 1, minWidth: 0, gap: textGap }, { pointerEvents: 'none' }]}>
        <Text style={{ ...labelStyle, color: useResolvedTheme().surfaces.group.foregrounds.text }}>
          {props.label}
        </Text>
        <If when={description()}>
          <Text
            class={prettyTextClass}
            style={{
              ...descriptionStyle,
              color: useResolvedTheme().surfaces.group.foregrounds.muted,
            }}
          >
            {description()}
          </Text>
        </If>
      </View>
      <Select
        items={props.choices}
        onOpenChange={({ open }) => {
          if (open) {
            clearDraftFocus();
            props.onOpen?.();
          }
        }}
        value={props.value}
        onChange={({ value }) => {
          clearDraftFocus();
          if (value !== null && value !== props.value) props.change(value);
        }}
        accessibilityLabel={props.label}
        disabled={props.disabled}
        cover={props.detailBelowLabel ? false : undefined}
        offset={4}
        margin={8}
        align="end"
        {...dropdownMotionConfig(useResolvedTheme(), 'bottom', 'end')}
        popupStyle={{
          ...themeFloatingStyle(),
          minWidth: props.detailBelowLabel ? Math.min(440, windowSize().width - 16) : 200,
          maxHeight: Math.min(360, Math.max(0, windowSize().height - 16)),
        }}
        renderGroup={(group) => (
          <Text
            style={[
              {
                ...themeSectionHeaderTextStyle(),
                color: useResolvedTheme().surfaces.floating.foregrounds.muted,
                paddingHorizontal: 8,
                paddingVertical: 4,
              },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {group.title}
          </Text>
        )}
        style={{ flexShrink: 1, minWidth: 0, maxWidth: '60%' }}
        trigger={
          <View
            style={{
              ...themeInteractiveTransition(),
              ...settingsControlSurfaceStyle(),
              minHeight: terminal ? 16 : touch ? 36 : 28,
              ...(terminal ? {} : { height: touch ? 36 : 28 }),
              paddingLeft: terminal ? 0 : 10,
              paddingRight: terminal ? 0 : 8,
              borderRadius: terminal ? themeRadius(8) : themeRadius(PILL),
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              minWidth: 0,
            }}
            hoverStyle={settingsControlHoverStyle()}
            activeStyle={settingsControlActiveStyle()}
            focusVisibleStyle={themeQuietFocusStyle()}
            disabledStyle={themeControlDisabledStyle()}
          >
            {props.preview}
            <Text
              style={[
                {
                  ...controlLabelStyle,
                  color: useResolvedTheme().surfaces.inline.foregrounds.text,
                  minWidth: 0,
                },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {current()?.title ?? props.placeholder ?? ''}
            </Text>
            <If when={!props.detailBelowLabel && current()?.detail}>
              <Text
                style={[
                  {
                    ...controlLabelStyle,
                    color: useResolvedTheme().surfaces.inline.foregrounds.muted,
                    flexShrink: 1,
                    minWidth: 0,
                  },
                  { numberOfLines: 1, textOverflow: 'ellipsis' },
                ]}
              >
                {`· ${current()?.detail}`}
              </Text>
            </If>
            <Icon
              name="down"
              color={useResolvedTheme().surfaces.inline.foregrounds.muted}
              size={14}
            />
          </View>
        }
        itemClass={`rounded-lg focus:bg-[${useResolvedTheme().states.hover}]`}
        renderItem={(item) => (
          <View style={themeMenuRowStyle()}>
            {props.choicePreview?.(item.value)}
            <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
              <Text
                style={{
                  ...captionTextStyle,
                  color: item.disabled
                    ? useResolvedTheme().surfaces.floating.foregrounds.muted
                    : useResolvedTheme().surfaces.floating.foregrounds.text,
                }}
              >
                {item.title}
              </Text>
              <If when={props.choices[item.index]?.detail}>
                <Text
                  style={{
                    ...detailTextStyle,
                    color: useResolvedTheme().surfaces.floating.foregrounds.muted,
                  }}
                >
                  {props.choices[item.index]?.detail}
                </Text>
              </If>
            </View>
            <View style={{ width: 16 }}>
              <If when={item.value === props.value}>
                <Icon
                  name="check"
                  color={useResolvedTheme().surfaces.floating.foregrounds.accentText}
                />
              </If>
            </View>
          </View>
        )}
      />
      {props.trailing}
    </View>
  );
}

function SettingsStepperButton(props: {
  label: string;
  icon: 'minus' | 'plus';
  disabled?: boolean;
  onPress(): void;
}) {
  const theme = () => useResolvedTheme();
  return (
    <Button
      pressScale="icon"
      emphasis="quiet"
      surface="group"
      accessibilityLabel={props.label}
      tooltip={<Tooltip content={props.label} />}
      disabled={props.disabled}
      onPress={() => {
        clearDraftFocus();
        props.onPress();
      }}
      style={{
        width: terminal ? 24 : touch ? 34 : 26,
        minHeight: terminal ? 16 : 0,
        paddingHorizontal: 0,
        paddingVertical: 0,
        ...(terminal ? { height: 16 } : { alignSelf: 'stretch' }),
        borderRadius: terminal ? 0 : themeRadius(PILL),
        alignItems: 'center',
        justifyContent: 'center',
        flexShrink: 0,
      }}
      focusVisibleStyle={themeQuietFocusStyle()}
      disabledStyle={themeControlDisabledStyle()}
    >
      <Icon
        name={props.icon}
        size={13}
        color={
          props.disabled
            ? theme().surfaces.inline.foregrounds.muted
            : theme().surfaces.inline.foregrounds.secondary
        }
      />
    </Button>
  );
}

/** A compact numeric stepper sharing height, fill, and corner radius with `SettingsSelect`. */
export function SettingsStepper(props: {
  label: string;
  description?: string;
  value: string;
  valueWidth?: number;
  decrementLabel: string;
  incrementLabel: string;
  decrementDisabled?: boolean;
  incrementDisabled?: boolean;
  onDecrement(): void;
  onIncrement(): void;
}) {
  return (
    <SettingsRow
      label={props.label}
      description={props.description}
      trailing={
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            flexShrink: 0,
            ...(terminal
              ? { gap: 4 }
              : {
                  ...settingsControlSurfaceStyle(),
                  height: touch ? 36 : 28,
                  borderRadius: themeRadius(PILL),
                  overflow: 'hidden',
                }),
          }}
        >
          <SettingsStepperButton
            label={props.decrementLabel}
            icon="minus"
            disabled={props.decrementDisabled}
            onPress={props.onDecrement}
          />
          <Text
            style={{
              ...controlLabelStyle,
              minWidth: props.valueWidth ?? 28,
              textAlign: 'center',
              color: useResolvedTheme().surfaces.inline.foregrounds.text,
              fontVariant: ['tabular-nums'],
            }}
          >
            {props.value}
          </Text>
          <SettingsStepperButton
            label={props.incrementLabel}
            icon="plus"
            disabled={props.incrementDisabled}
            onPress={props.onIncrement}
          />
        </View>
      }
    />
  );
}

const fieldStyle = (disabled?: boolean, error?: boolean) => {
  const theme = useResolvedTheme();
  return {
    ...inputTextStyle,
    ...(touch
      ? { fontSize: 16, lineHeight: 22 }
      : terminal
        ? {}
        : { fontSize: theme.typography.fontSizes.secondary, lineHeight: 18 }),
    color: disabled
      ? theme.surfaces.inline.foregrounds.muted
      : theme.surfaces.inline.foregrounds.text,
    placeholderColor: theme.surfaces.inline.foregrounds.muted,
    backgroundColor: terminal ? theme.surfaces.panel.background : settingsControlFill(),
    borderWidth: theme.geometry.lineWidth,
    borderColor: error ? theme.colors.danger : theme.colors.line,
    borderRadius: inputBorderRadius(),
    paddingHorizontal: terminal ? 0 : 10,
    paddingVertical: terminal ? 0 : 4,
    ...controlShadow(),
  };
};

export const settingsSegmentStyle = () =>
  ({
    minHeight: terminal ? 16 : touch ? 32 : 24,
    ...(terminal ? {} : { height: touch ? 32 : 24 }),
    paddingHorizontal: 10,
    paddingVertical: terminal ? 8 : 0,
    borderRadius: terminal ? themeRadius(8) : themeRadius(PILL),
    justifyContent: 'center',
    alignItems: 'center',
    flexShrink: 0,
  }) as const;

export function SettingsSegmented(props: {
  label: string;
  description?: string;
  value: string | null;
  choices: SettingsChoice[];
  disabled?: boolean;
  change(value: string): void;
}) {
  return (
    <SettingsRow
      label={props.label}
      description={props.description}
      trailing={
        <SegmentedControl
          size="sm"
          accessibilityLabel={props.label}
          value={(props.value ?? '') as string}
          disabled={props.disabled}
          options={props.choices.map((choice) => ({
            value: choice.value,
            label: choice.title,
            disabled: choice.disabled,
          }))}
          onChange={(next) => {
            clearDraftFocus();
            props.change(next);
          }}
          style={{
            flexShrink: 1,
            ...(terminal ? { gap: 4, padding: 0, backgroundColor: 'transparent' } : {}),
          }}
          segmentStyle={settingsSegmentStyle()}
        />
      }
    />
  );
}

/** Several fields that belong together in one row, such as a name and its value. */
export function SettingsFields(props: { children: JSX.Element }) {
  return (
    <View style={rowStyle}>
      <RowLine />
      {props.children}
    </View>
  );
}

type DraftField = {
  node: InputRef;
  editable(): boolean;
  selection?: { start: number; end: number };
};
type DraftFocusScope = { field?: DraftField };
// Plugins can bundle their own copy of this module in the shared UI VM.
const draftFocusSlot = Symbol.for('maka.settings.draft-focus-context');
const sharedDraftFocus = globalThis as typeof globalThis & {
  [draftFocusSlot]?: ReturnType<typeof context<DraftFocusScope | null>>;
};
const draftFocusTarget = (sharedDraftFocus[draftFocusSlot] ??= context<DraftFocusScope | null>(
  null,
));
export const SettingsDraftFocusProvider = draftFocusTarget.Provider;

function clearDraftFocus() {
  const scope = draftFocusTarget();
  if (scope) scope.field = undefined;
}

/** A sidebar click can blur the editor before the native dialog records its previous focus. */
export function draftFieldFocus(editable: () => boolean, onFocus?: () => void) {
  const scope = draftFocusTarget();
  if (!scope) return { onFocus };
  let field: DraftField | undefined;
  cleanup(() => {
    if (scope.field === field) scope.field = undefined;
  });
  return {
    ref: (node: InputRef) => {
      field = { node, editable };
    },
    onFocus() {
      scope.field = field;
      onFocus?.();
    },
    onSelectionChange({ start, end }: { start: number; end: number }) {
      if (field) field.selection = { start, end };
    },
  };
}

/** A field inside `SettingsFields`, named only for assistive technology and its placeholder. */
export function SettingsInlineInput(props: {
  ref?: (node: InputRef) => void;
  label: string;
  value: string;
  change(value: string): void;
  placeholder?: string;
  masked?: boolean;
  disabled?: boolean;
  grow?: number;
  onFocus?: () => void;
  onBlur?: () => void;
}) {
  const focus = draftFieldFocus(() => !props.disabled, props.onFocus);
  return (
    <Input
      {...focus}
      onBlur={props.onBlur}
      ref={(node) => {
        focus.ref?.(node);
        props.ref?.(node);
      }}
      accessibilityLabel={props.label}
      value={props.value}
      placeholder={props.placeholder ?? props.label}
      onChange={({ value }) => props.change(value)}
      masked={props.masked}
      readonly={props.disabled}
      autoCapitalize="none"
      autoCorrect={false}
      style={{
        ...fieldStyle(props.disabled),
        flex: props.grow ?? 1,
        minWidth: 0,
        height: terminal ? 16 : 28,
      }}
      focusStyle={{ borderColor: useResolvedTheme().colors.accent }}
    />
  );
}

/** Filters the groups below it; shown only once a list is too long to scan. */
export function SettingsSearch(props: {
  label: string;
  value: string;
  change(value: string): void;
  autoFocus?: boolean;
  composing?(value: boolean): void;
  ref?: (node: InputRef) => void;
  onSubmit?(): void;
  onFocus?: () => void;
  onBlur?: () => void;
  contained?: boolean;
  sidebar?: boolean;
}) {
  const theme = () => useResolvedTheme();
  if (terminal) {
    return (
      <Input
        onFocus={props.onFocus}
        onBlur={props.onBlur}
        ref={props.ref}
        accessibilityLabel={props.label}
        autoFocus={props.autoFocus}
        placeholder={`${props.label}…`}
        value={props.value}
        onChange={({ value }) => props.change(value)}
        onCompositionChange={({ composing }) => props.composing?.(composing)}
        onSubmit={props.onSubmit}
        submitBehavior="submit"
        autoCapitalize="none"
        autoCorrect={false}
        style={{
          ...fieldStyle(),
          backgroundColor: props.contained
            ? theme().surfaces.panel.background
            : theme().colors.background,
          height: 16,
          paddingHorizontal: inset,
          ...(props.contained ? { flex: 1, minWidth: 160 } : {}),
        }}
        focusStyle={{ borderColor: theme().colors.accent }}
      />
    );
  }
  const focused = signal(false);
  let input: InputRef | undefined;
  return (
    <View
      onPress={() => input?.focus()}
      focusable={false}
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
        height: props.sidebar ? sidebarRowHeight() : touch ? 36 : props.contained ? 28 : 30,
        paddingHorizontal: props.sidebar ? 8 : 10,
        backgroundColor: focused()
          ? theme().colors.background
          : props.contained
            ? settingsControlFill()
            : theme().colors.surface,
        borderWidth: theme().geometry.lineWidth,
        borderColor: focused() ? themeInk(theme().dark ? 0.32 : 0.24) : theme().colors.line,
        borderRadius: props.sidebar ? themeRadius(CONTROL_RADIUS) : inputBorderRadius(),
        ...controlShadow(),
        ...themeInteractiveTransition(),
        ...(props.contained ? { flex: 1, minWidth: 160 } : {}),
      }}
    >
      <Icon
        name="search"
        size={props.sidebar ? sidebarIconSize() : 14}
        color={
          focused()
            ? theme().surfaces.inline.foregrounds.text
            : theme().surfaces.inline.foregrounds.muted
        }
      />
      <Input
        ref={(node) => {
          input = node;
          props.ref?.(node);
        }}
        accessibilityLabel={props.label}
        autoFocus={!touch && props.autoFocus}
        placeholder={`${props.label}…`}
        value={props.value}
        onChange={({ value }) => props.change(value)}
        onCompositionChange={({ composing }) => props.composing?.(composing)}
        onFocus={() => {
          focused.set(true);
          props.onFocus?.();
        }}
        onBlur={() => {
          focused.set(false);
          props.onBlur?.();
        }}
        onSubmit={props.onSubmit}
        submitBehavior="submit"
        autoCapitalize="none"
        autoCorrect={false}
        style={{
          ...inputTextStyle,
          ...(touch
            ? { fontSize: 16, lineHeight: 22 }
            : { fontSize: theme().typography.fontSizes.secondary, lineHeight: 18 }),
          flex: 1,
          minWidth: 0,
          height: '100%',
          color: theme().surfaces.inline.foregrounds.text,
          placeholderColor: theme().surfaces.inline.foregrounds.muted,
          backgroundColor: 'transparent',
          borderWidth: 0,
          paddingHorizontal: 0,
          paddingVertical: 0,
        }}
      />
      <Presence
        when={props.value.length > 0}
        class={`transition-[opacity,transform] duration-${theme().motion.indicatorIn} ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none`}
        startingClass="opacity-0 scale-[0.75]"
        endingClass={`opacity-0 scale-[0.75] duration-${theme().motion.indicatorOut}`}
        style={{ flexShrink: 0, pointerEvents: props.value.length > 0 ? 'auto' : 'none' }}
      >
        <IconButton
          size="sm"
          surface="group"
          icon="close"
          iconSize={12}
          label={tr('Clear')}
          disabled={props.value.length === 0}
          onPress={() => {
            if (props.value.length > 0) {
              props.change('');
              input?.focus();
            }
          }}
          style={{ width: 20, minHeight: 20, height: 20, borderRadius: themeRadius(PILL) }}
        />
      </Presence>
    </View>
  );
}

/** A typed value in a row: label on the left, the field filling the right. */
export function SettingsInput(props: {
  ref?: (node: InputRef) => void;
  label: string;
  description?: string;
  stacked?: boolean;
  inputMaxWidth?: number;
  value: string;
  change(value: string): void;
  /** The value typed is done: Return, or the focus left the field. */
  commit?(): void;
  /** Return pressed in the field (does not run on blur). */
  onSubmit?(): void;
  placeholder?: string;
  masked?: boolean;
  readonly?: boolean;
  disabled?: boolean;
  autoFocus?: boolean;
  error?: string;
  note?: string;
  action?: {
    label: string;
    accessibilityLabel?: string;
    disabled?: boolean;
    onPress(): void;
  };
}) {
  const revealed = signal(false);
  const focused = signal(false);
  const focus = draftFieldFocus(
    () => !props.readonly && !props.disabled,
    () => {
      if (props.masked) focused.set(true);
    },
  );
  let input: InputRef | undefined;
  effect(() => {
    const masked = Boolean(props.masked);
    if (!masked) focused.set(false);
    if (!masked || props.disabled || (!props.value && !focused())) revealed.set(false);
  });
  const isMasked = () => Boolean(props.masked) && !revealed();
  const toggleLabel = () =>
    revealed()
      ? tr('Hide {label}', { label: props.label })
      : tr('Reveal {label}', { label: props.label });
  const submit = () => {
    if (props.disabled || props.readonly) return;
    props.commit?.();
    props.onSubmit?.();
  };
  const stacked = () => Boolean(props.stacked) || (!terminal && windowSize().width < 520);
  return (
    <View
      style={{
        ...rowStyle,
        flexDirection: stacked() ? 'column' : 'row',
        alignItems: stacked()
          ? 'stretch'
          : props.error || props.note || props.action
            ? 'flex-start'
            : 'center',
      }}
    >
      <RowLine />
      <View
        style={[
          stacked()
            ? { width: '100%', minWidth: 0, gap: textGap }
            : { flex: 1, minWidth: 0, gap: textGap },
          { pointerEvents: 'none' },
        ]}
      >
        <Text style={{ ...labelStyle, color: useResolvedTheme().surfaces.group.foregrounds.text }}>
          {props.label}
        </Text>
        <If when={props.description}>
          <Text
            class={prettyTextClass}
            style={{
              ...descriptionStyle,
              color: useResolvedTheme().surfaces.group.foregrounds.muted,
            }}
          >
            {props.description}
          </Text>
        </If>
      </View>
      <View
        style={{
          ...(stacked()
            ? { minWidth: 0, maxWidth: props.inputMaxWidth }
            : {
                width: props.inputMaxWidth ?? 300,
                maxWidth: '52%',
                minWidth:
                  props.inputMaxWidth !== undefined ? Math.min(props.inputMaxWidth, 120) : 0,
                flexShrink: 1,
              }),
          gap: 4,
        }}
      >
        <If
          when={props.masked}
          else={
            <Input
              {...focus}
              ref={(node) => {
                focus.ref?.(node);
                input = node;
                props.ref?.(node);
              }}
              accessibilityLabel={props.label}
              autoFocus={!touch && props.autoFocus}
              value={props.value}
              placeholder={props.placeholder}
              onChange={({ value }) => props.change(value)}
              onSubmit={props.onSubmit || props.commit ? submit : undefined}
              onBlur={props.commit && (() => props.commit?.())}
              readonly={props.readonly || props.disabled}
              autoCapitalize="none"
              autoCorrect={false}
              style={{
                ...fieldStyle(props.disabled, !!props.error),
                ...(touch ? { fontSize: 16, lineHeight: 22 } : {}),
                height: terminal ? 16 : touch ? 36 : 28,
              }}
              focusStyle={{ borderColor: useResolvedTheme().colors.accent }}
            />
          }
        >
          <View
            style={
              terminal
                ? { flexDirection: 'row', alignItems: 'center', gap: 8 }
                : {
                    flexDirection: 'row',
                    alignItems: 'center',
                    height: touch ? 36 : 28,
                    paddingRight: 2,
                    backgroundColor: settingsControlFill(),
                    borderWidth: useResolvedTheme().geometry.lineWidth,
                    borderColor: props.error
                      ? useResolvedTheme().colors.danger
                      : focused()
                        ? useResolvedTheme().colors.accent
                        : useResolvedTheme().colors.line,
                    borderRadius: inputBorderRadius(),
                    ...controlShadow(),
                  }
            }
          >
            <Input
              {...focus}
              ref={(node) => {
                focus.ref?.(node);
                input = node;
                props.ref?.(node);
              }}
              accessibilityLabel={props.label}
              autoFocus={!touch && props.autoFocus}
              value={props.value}
              placeholder={props.placeholder}
              onChange={({ value }) => props.change(value)}
              onSubmit={props.onSubmit || props.commit ? submit : undefined}
              onBlur={() => {
                focused.set(false);
                props.commit?.();
              }}
              masked={isMasked()}
              holdToDictate={!props.masked}
              readonly={props.readonly || props.disabled}
              autoCapitalize="none"
              autoCorrect={false}
              style={
                terminal
                  ? {
                      ...fieldStyle(props.disabled, !!props.error),
                      flex: 1,
                      minWidth: 0,
                      height: 16,
                    }
                  : {
                      ...inputTextStyle,
                      ...(touch
                        ? { fontSize: 16, lineHeight: 22 }
                        : {
                            fontSize: useResolvedTheme().typography.fontSizes.secondary,
                            lineHeight: 18,
                          }),
                      color: props.disabled
                        ? useResolvedTheme().surfaces.inline.foregrounds.muted
                        : useResolvedTheme().surfaces.inline.foregrounds.text,
                      placeholderColor: useResolvedTheme().surfaces.inline.foregrounds.muted,
                      flex: 1,
                      minWidth: 0,
                      alignSelf: 'stretch',
                      paddingLeft: 10,
                      paddingRight: 4,
                      paddingVertical: 0,
                    }
              }
              focusStyle={terminal ? { borderColor: useResolvedTheme().colors.accent } : undefined}
            />
            <Button
              emphasis="quiet"
              surface="group"
              accessibilityLabel={toggleLabel()}
              tooltip={<Tooltip content={toggleLabel()} />}
              selected={revealed()}
              disabled={props.disabled}
              onPress={() => revealed.set(!revealed())}
              style={
                terminal
                  ? {
                      height: 16,
                      minHeight: 16,
                      paddingHorizontal: 4,
                      paddingVertical: 0,
                      backgroundColor: 'transparent',
                      alignItems: 'center',
                      justifyContent: 'center',
                      flexShrink: 0,
                    }
                  : {
                      width: 24,
                      minHeight: 22,
                      height: 22,
                      paddingHorizontal: 0,
                      paddingVertical: 0,
                      backgroundColor: 'transparent',
                      borderRadius: themeRadius(6),
                      alignItems: 'center',
                      justifyContent: 'center',
                      flexShrink: 0,
                    }
              }
              focusStyle={themeQuietFocusStyle()}
              disabledStyle={themeControlDisabledStyle()}
            >
              <Icon
                name={revealed() ? 'eyeOff' : 'eye'}
                color={
                  revealed()
                    ? useResolvedTheme().surfaces.inline.foregrounds.text
                    : useResolvedTheme().surfaces.inline.foregrounds.muted
                }
                size={14}
              />
            </Button>
          </View>
        </If>
        <If when={props.error}>
          <Text
            style={{
              ...descriptionStyle,
              color: resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'danger'),
            }}
          >
            {props.error}
          </Text>
        </If>
        <If when={!props.error && props.note}>
          <Text
            class={prettyTextClass}
            style={{
              ...descriptionStyle,
              color: useResolvedTheme().surfaces.group.foregrounds.muted,
            }}
          >
            {props.note}
          </Text>
        </If>
        <If when={!props.error && props.action}>
          <View style={{ flexDirection: 'row', alignItems: 'center' }}>
            <SettingsButton
              label={props.action!.label}
              accessibilityLabel={props.action!.accessibilityLabel}
              disabled={props.action!.disabled}
              onPress={() => {
                props.action!.onPress();
                input?.focus();
              }}
            />
          </View>
        </If>
      </View>
    </View>
  );
}

/**
 * Multi-line text sized in whole lines. While it is not being edited and holds
 * more than it shows, its last line fades into the background.
 */
export function SettingsTextArea(props: {
  label: string;
  value: string;
  change(value: string): void;
  lines?: number;
  placeholder?: string;
  readonly?: boolean;
  disabled?: boolean;
  autoFocus?: boolean;
  monospace?: boolean;
  flush?: boolean;
  error?: string;
}) {
  const lineHeight = terminal ? 16 : touch ? 22 : 19;
  const padding = terminal ? 0 : 8;
  const visible = () => (props.lines ?? 8) * lineHeight;
  const focused = signal(false);
  const focus = draftFieldFocus(
    () => !props.readonly && !props.disabled,
    () => focused.set(true),
  );
  const measured = signal(0);
  const text = () => ({
    ...inputTextStyle,
    ...(touch ? { fontSize: 16 } : terminal ? {} : { fontSize: FONT_SIZES.secondary }),
    lineHeight,
    ...(props.monospace
      ? { fontFamily: 'monospace', fontSize: touch ? 16 : FONT_SIZES.secondary }
      : {}),
  });
  return (
    <View style={props.flush ? { gap: 4 } : { gap: 4, padding: inset }}>
      <If when={!props.flush}>
        <RowLine />
      </If>
      <View style={{ height: visible() + 2 * padding + 2, minHeight: 0 }}>
        <Input
          {...focus}
          accessibilityLabel={props.label}
          autoFocus={props.autoFocus}
          value={props.value}
          placeholder={props.placeholder}
          onChange={({ value }) => props.change(value)}
          onBlur={() => focused.set(false)}
          multiline
          submitBehavior="newline"
          readonly={props.readonly || props.disabled}
          autoCapitalize="none"
          autoCorrect={false}
          style={{
            ...fieldStyle(props.disabled, !!props.error),
            ...text(),
            paddingVertical: padding,
            paddingHorizontal: terminal ? 0 : 12,
            borderRadius: terminal ? 0 : themeRadius(12),
            flex: 1,
          }}
          focusStyle={{ borderColor: useResolvedTheme().colors.accent }}
        />
        <If when={!terminal}>
          {/* Lays the text out at the editor's width to learn whether it overflows. */}
          <Text
            accessibilityElementsHidden
            onLayout={(event) => measured.set(event.bounds.size.height)}
            style={[
              {
                ...text(),
                position: 'absolute',
                left: 13,
                right: 13,
                top: 0,
                opacity: 0,
              },
              { pointerEvents: 'none' },
            ]}
          >
            {props.value}
          </Text>
          <If when={!focused() && measured() > visible()}>
            <Canvas
              accessibilityElementsHidden
              style={[
                { position: 'absolute', left: 1, right: 1, bottom: 1, height: 2 * lineHeight },
                { pointerEvents: 'none' },
              ]}
              draw={(cx, size) => {
                const fill = settingsControlFill();
                const fade = cx.createLinearGradient(0, 0, 0, size.height);
                fade.addColorStop(0, `${fill}00`);
                fade.addColorStop(1, fill);
                cx.fillStyle = fade;
                cx.beginPath();
                cx.roundRect(0, 0, size.width, size.height, [0, 0, 11, 11]);
                cx.fill();
              }}
            />
          </If>
        </If>
      </View>
      <If when={props.error}>
        <Text
          style={{
            ...descriptionStyle,
            color: resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'danger'),
          }}
        >
          {props.error}
        </Text>
      </If>
    </View>
  );
}

export type SettingsButtonProps = {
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
  tooltip?: string | JSX.Element;
  autoFocus?: boolean;
  style?: ViewStyle;
};

/** A command in a section header, a row or the footer. */
export function SettingsButton(props: SettingsButtonProps) {
  const raisedSurface = () =>
    !terminal && !props.selected && props.tone !== 'primary' && props.tone !== 'quiet';
  const fillColor = () => props.fill ?? (raisedSurface() ? settingsControlFill() : undefined);
  const emphasis = () =>
    props.tone === 'primary' ? 'primary' : props.tone === 'quiet' ? 'quiet' : 'default';
  const buttonTone = () => (props.tone === 'danger' ? 'danger' : 'neutral');
  const segment = () =>
    !terminal && Boolean(props.selected) && props.tone !== 'primary' && props.tone !== 'quiet';
  return (
    <Button
      ref={props.ref}
      emphasis={emphasis()}
      tone={buttonTone()}
      surface="group"
      size="sm"
      fill={fillColor()}
      pressScale={segment() ? 'none' : props.iconOnly ? 'icon' : undefined}
      label={props.iconOnly ? undefined : props.label}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      icon={props.icon}
      loading={props.loading}
      selected={props.selected}
      disabled={props.disabled}
      autoFocus={props.autoFocus}
      tooltip={
        props.tooltip ?? (props.iconOnly ? (props.accessibilityLabel ?? props.label) : undefined)
      }
      onPressDown={props.onPressDown}
      onPressUp={props.onPressUp}
      onPress={props.onPress}
      style={
        terminal
          ? props.style
          : {
              ...(raisedSurface() ? settingsControlSurfaceStyle() : {}),
              ...(props.fill ? { backgroundColor: props.fill } : {}),
              ...(props.iconOnly ? { paddingHorizontal: 6 } : {}),
              minHeight: touch ? 36 : 28,
              height: touch ? 36 : 28,
              paddingVertical: 0,
              ...props.style,
            }
      }
    />
  );
}

/** Editors close on Cancel. An in-place discard keeps the settings section open. */
export function SettingsFormFooter(
  props: {
    saveLabel: string;
    canSave: boolean;
    busy: boolean;
    save(): void;
    extra?: JSX.Element;
  } & ({ cancel(): void } | { discard(): void; section: string }),
) {
  const staysOnPage = 'discard' in props;
  return (
    <>
      {props.extra}
      <SettingsButton
        label={staysOnPage ? tr('Discard changes') : tr('Cancel')}
        accessibilityLabel={
          staysOnPage
            ? tr('Discard changes to {section} settings', { section: props.section })
            : undefined
        }
        tone="quiet"
        disabled={props.busy}
        onPress={staysOnPage ? props.discard : props.cancel}
      />
      <SettingsButton
        label={tr('Save')}
        accessibilityLabel={props.saveLabel}
        tone="primary"
        disabled={!props.canSave}
        onPress={props.save}
      />
    </>
  );
}

/** A failed read, where its data would be, with the way back. */
export function SettingsProblem(props: {
  message?: string;
  retry?: () => void;
  surface?: 'panel' | 'group' | 'modal';
}) {
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 12,
        paddingHorizontal: inset,
        minHeight: terminal ? 16 : 28,
      }}
    >
      <If when={props.message}>
        <Text
          style={[
            {
              ...captionTextStyle,
              color: resolveSurfaceStatusForeground(
                useResolvedTheme(),
                props.surface ?? 'panel',
                'danger',
              ),
              flex: 1,
            },
            { userSelect: 'text' },
          ]}
        >
          {props.message}
        </Text>
      </If>
      <If when={props.retry}>
        <SettingsButton label={tr('Retry')} onPress={props.retry!} />
      </If>
    </View>
  );
}

/** Keeps the decision and its actions together above the settings page. */
export function SettingsConfirm(props: {
  title: string;
  titleIcon?: JSX.Element;
  body?: string;
  note?: string;
  error?: string;
  confirm: string;
  confirmDisabled?: boolean;
  cancel?: string;
  cancelAccessibilityLabel?: string;
  destructive?: boolean;
  disabled?: boolean;
  children?: JSX.Element;
  onConfirm(): void;
  onCancel(): void;
}) {
  const cancel = () => {
    if (!props.disabled) props.onCancel();
  };
  return (
    <ModalDialog
      size="alert"
      role="alertdialog"
      accessibilityLabel={props.title}
      accessibilityDescription={props.body}
      onCancel={cancel}
    >
      <Scroll style={{ flexShrink: 1, minHeight: 0 }} contentStyle={{ gap: 12 }}>
        <DialogHeader icon={props.titleIcon} title={props.title} detail={props.body} wrapTitle />
        {props.children}
        <If when={props.note}>
          <Text
            style={{
              ...captionTextStyle,
              color: useResolvedTheme().surfaces.modal.foregrounds.secondary,
            }}
          >
            {props.note}
          </Text>
        </If>
        <If when={props.error}>
          <SettingsProblem message={props.error} surface="modal" />
        </If>
      </Scroll>
      <DialogFooter>
        <SettingsButton
          label={props.cancel ?? tr('Cancel')}
          accessibilityLabel={props.cancelAccessibilityLabel}
          tone="quiet"
          autoFocus
          disabled={props.disabled}
          onPress={cancel}
        />
        <SettingsButton
          label={props.confirm}
          tone={props.destructive ? 'danger' : 'primary'}
          disabled={props.disabled || props.confirmDisabled}
          onPress={props.onConfirm}
        />
      </DialogFooter>
    </ModalDialog>
  );
}

/** A deliberate pre-submit acknowledgement inside a confirmation dialog. */
export function SettingsConsentCheck(props: {
  label: string;
  accessibilityLabel?: string;
  checked: boolean;
  disabled?: boolean;
  onChange(): void;
}) {
  return (
    <Checkbox
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      checked={props.checked}
      indicator={
        <ChoiceIndicator kind="checkbox" checked={props.checked} disabled={props.disabled} />
      }
      disabled={props.disabled}
      onChange={
        typeof props.onChange === 'function'
          ? () => {
              clearDraftFocus();
              props.onChange();
            }
          : props.onChange
      }
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 10,
        minHeight: terminal ? 16 : 40,
        paddingHorizontal: terminal ? 4 : 12,
        paddingVertical: terminal ? 2 : 10,
        borderRadius: terminal ? themeRadius(6) : themeRadius(12),
        ...(terminal
          ? {}
          : {
              backgroundColor: useResolvedTheme().colors.raised,
              borderWidth: useResolvedTheme().geometry.lineWidth,
              borderColor:
                props.checked && !props.disabled
                  ? useResolvedTheme().colors.line
                  : useResolvedTheme().colors.lineSoft,
            }),
        cursor: props.disabled || terminal ? undefined : 'pointer',
      }}
      hoverStyle={
        terminal || props.disabled
          ? undefined
          : { backgroundColor: themeLayered(useResolvedTheme().colors.raised, 'hover') }
      }
      focusStyle={themeControlFocusStyle()}
      disabledStyle={themeControlDisabledStyle()}
    >
      <Text
        style={{
          ...labelStyle,
          color: useResolvedTheme().surfaces.inline.foregrounds.text,
          flex: 1,
          minWidth: 0,
        }}
      >
        {props.label}
      </Text>
    </Checkbox>
  );
}

/** Asks before leaving a page with unsaved changes; the name says which draft. */
export function SettingsDiscard(props: { name?: string; onDiscard(): void; onKeep(): void }) {
  const scope = draftFocusTarget();
  const field = scope?.field;
  const selection = field?.selection;
  const keep = () => {
    props.onKeep();
    if (field?.editable())
      requestAnimationFrame(() => {
        if (scope?.field !== field || !field.editable() || hasOpenModalSurface()) return;
        field.node.focus();
        if (selection) field.node.setSelection(selection.start, selection.end);
      });
  };
  return (
    <SettingsConfirm
      title={tr('Discard unsaved changes?')}
      body={props.name}
      confirm={tr('Discard changes')}
      cancel={tr('Keep editing')}
      destructive
      onConfirm={props.onDiscard}
      onCancel={keep}
    />
  );
}
