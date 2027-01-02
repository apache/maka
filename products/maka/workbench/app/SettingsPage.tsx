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
import type { InputRef, ScrollRef, ViewRef } from 'nsh';
import { Presence } from 'nsh/base';
import {
  Button,
  controlWellRadius,
  FONT_SIZES,
  FONT_WEIGHTS,
  IconButton,
  lookRadius,
  MOTION_TW,
  PILL,
  Select,
  Tab,
  Tabs,
  Tooltip,
  useResolvedTheme,
  useUiOverlays,
} from '@maka-agent/ui';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { Icon } from './Icon';
import { hasOpenModalSurface } from './ModalDialog';
import { sidebarIconSize, sidebarRowHeight } from './chrome';
import { CONTROL_RADIUS } from './sideCardLayout';
import { tr } from './locale';
import {
  captionTextStyle,
  clearDraftFocus,
  controlLabelStyle,
  controlShadow,
  descriptionStyle,
  detailTextStyle,
  fieldStyle,
  inputBorderRadius,
  inputTextStyle,
  inset,
  labelStyle,
  prettyTextClass,
  raisedShadow,
  RowLine,
  rowStyle,
  settingsColumnStyle,
  settingsControlActiveStyle,
  settingsControlFill,
  settingsControlHoverStyle,
  settingsControlSurfaceStyle,
  settingsGutter,
  SettingsRow,
  textGap,
  themeControlDisabledStyle,
  themeControlFocusStyle,
  themeFloatingStyle,
  themeInk,
  themeInteractiveTransition,
  themeLayered,
  themeMenuRowStyle,
  themeQuietFocusStyle,
  themeRadius,
  themeSectionHeaderTextStyle,
  themeSegmentedThumbStyle,
  type SettingsChoice,
} from '../../../../plugins/shared/ui/SettingsKit.tsx';

export * from '../../../../plugins/shared/ui/SettingsKit.tsx';

const terminal = platform.idiom === 'terminal';
const touch = platform.idiom === 'phone' || platform.idiom === 'pad';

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
  const overlays = useUiOverlays();
  const isModalOpen = () => overlays.hasOpenModal() || hasOpenModalSurface();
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
    if (untracked(isModalOpen)) {
      sawModal = true;
      return;
    }
    queueMicrotask(() => {
      if (
        !alive ||
        pendingFocusKey !== targetKey ||
        untracked(() => props.value) === targetKey ||
        untracked(isModalOpen)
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
    const modalOpen = isModalOpen();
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
          untracked(isModalOpen)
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
        <Scroll
          horizontal
          scrollbar={false}
          focusable={false}
          fadingEdgeLength={12}
          style={{ flexShrink: 0 }}
        >
          <Tabs
            variant={terminal ? 'pill' : 'segmented'}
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
        options={props.choices.map((choice) => ({
          value: choice.value,
          label: choice.title,
          detail: choice.detail,
          disabled: choice.disabled,
          group: choice.group,
        }))}
        onOpenChange={({ open }) => {
          if (open) {
            clearDraftFocus();
            props.onOpen?.();
          }
        }}
        value={props.value}
        onChange={(value) => {
          clearDraftFocus();
          if (value !== null && value !== props.value) props.change(value);
        }}
        accessibilityLabel={props.label}
        disabled={props.disabled}
        cover={props.detailBelowLabel ? false : undefined}
        offset={4}
        margin={8}
        align="end"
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
        class={`transition-[opacity,transform] duration-${theme().motion.indicatorIn} ${MOTION_TW.ease} ${MOTION_TW.reduce}`}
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
