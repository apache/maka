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

import { Text, View, platform, type JSX, type ViewStyle } from 'nsh';
import {
  Button,
  COMPOSER_TRAY_INSET,
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  UiIcon,
  resolveControlStyle,
  resolveDisabledStyle,
  resolveFeedbackSurfaceRecipe,
  resolveFocusRingStyle,
  resolveReadingTextStyle,
  resolveSecondaryTextStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  type FeedbackSurfaceKind,
} from '@maka-agent/ui';
import { tr } from './locale';

export type FeedbackTone = 'danger' | 'warning' | 'info';

export interface RegionFeedbackAction {
  readonly label: string;
  readonly onPress: () => void;
  readonly primary?: boolean;
  readonly disabled?: boolean;
}

export function toneIcon(tone: FeedbackTone): 'statusError' | 'warning' | 'info' {
  switch (tone) {
    case 'danger':
      return 'statusError';
    case 'warning':
      return 'warning';
    case 'info':
      return 'info';
  }
}

export function CompactFeedbackButton(props: {
  label: string;
  primary?: boolean;
  disabled?: boolean;
  inert?: boolean;
  surface?: FeedbackSurfaceKind;
  tone?: FeedbackTone;
  onPress: () => void;
}) {
  const theme = () => useResolvedTheme();
  const fb = () =>
    resolveFeedbackSurfaceRecipe(theme(), props.surface ?? 'floating', props.tone ?? 'info');
  return (
    <Button
      emphasis="quiet"
      surface={fb().hostSurface}
      accessibilityLabel={props.label}
      disabled={props.disabled || props.inert}
      onPress={props.onPress}
      style={{
        minHeight: 24,
        height: 24,
        paddingHorizontal: 8,
        paddingVertical: 0,
        borderRadius: resolveThemeNominalRadius(theme(), PILL),
        justifyContent: 'center',
        alignItems: 'center',
        flexShrink: 0,
      }}
      hoverStyle={{ backgroundColor: fb().hoverBackgroundColor }}
      activeStyle={{ backgroundColor: fb().pressBackgroundColor }}
      focusStyle={resolveFocusRingStyle(theme())}
      disabledStyle={props.disabled ? resolveDisabledStyle(theme()) : undefined}
    >
      <Text
        style={{
          ...resolveSecondaryTextStyle(theme()),
          fontWeight: props.primary ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
          color: props.primary ? fb().actionPrimaryColor : fb().actionSecondaryColor,
        }}
      >
        {props.label}
      </Text>
    </Button>
  );
}

export function CompactDismissButton(props: {
  label?: string;
  inert?: boolean;
  surface?: FeedbackSurfaceKind;
  tone?: FeedbackTone;
  onPress: () => void;
}) {
  const theme = () => useResolvedTheme();
  const fb = () =>
    resolveFeedbackSurfaceRecipe(theme(), props.surface ?? 'floating', props.tone ?? 'info');
  const label = () => props.label ?? tr('Dismiss');
  return (
    <Button
      emphasis="quiet"
      surface={fb().hostSurface}
      pressScale="icon"
      accessibilityLabel={label()}
      tooltip={label()}
      disabled={props.inert}
      onPress={props.onPress}
      style={{
        width: 24,
        minHeight: 24,
        height: 24,
        paddingHorizontal: 0,
        paddingVertical: 0,
        borderRadius: resolveThemeNominalRadius(theme(), 6),
        justifyContent: 'center',
        alignItems: 'center',
        flexShrink: 0,
      }}
      hoverStyle={{ backgroundColor: fb().hoverBackgroundColor }}
      activeStyle={{ backgroundColor: fb().pressBackgroundColor }}
      focusStyle={resolveFocusRingStyle(theme())}
    >
      <UiIcon name="close" size={13} color={fb().dismissColor} />
    </Button>
  );
}

/**
 * Mode C1: Centered region empty-error replacement when a pane/list has no content to display.
 */
export function RegionEmptyError(props: {
  title: string;
  detail?: string;
  tone?: FeedbackTone;
  icon?: string;
  surface?: 'panel' | 'chrome';
  compact?: boolean;
  retry?: () => void;
  retryLabel?: string;
  action?: RegionFeedbackAction;
  secondaryAction?: RegionFeedbackAction;
  actions?: readonly RegionFeedbackAction[];
  style?: ViewStyle;
}) {
  const theme = () => useResolvedTheme();
  const tone = () => props.tone ?? 'danger';
  const surface = () => props.surface ?? 'panel';
  const fb = () => resolveFeedbackSurfaceRecipe(theme(), surface(), tone());
  const iconName = () => props.icon ?? toneIcon(tone());
  const compact = () => props.compact ?? false;
  const resolvedActions = (): readonly RegionFeedbackAction[] => {
    if (props.actions) return props.actions;
    const list: RegionFeedbackAction[] = [];
    if (props.secondaryAction) {
      list.push({ ...props.secondaryAction, primary: props.secondaryAction.primary ?? false });
    }
    const primary =
      props.action ??
      (props.retry
        ? {
            label: props.retryLabel ?? tr('Retry'),
            onPress: props.retry,
            primary: true,
          }
        : undefined);
    if (primary) {
      list.push({ ...primary, primary: primary.primary ?? true });
    }
    return list;
  };

  return (
    <View
      style={{
        flex: 1,
        minHeight: 0,
        justifyContent: 'center',
        alignItems: 'center',
        padding: compact() ? 16 : 32,
        gap: compact() ? 8 : 12,
        ...props.style,
      }}
    >
      <If when={!theme().terminal}>
        <View
          style={{
            width: compact() ? 36 : 48,
            height: compact() ? 36 : 48,
            borderRadius: resolveThemeNominalRadius(theme(), compact() ? 10 : 12),
            backgroundColor: fb().containerBg,
            borderWidth: theme().geometry.lineWidth,
            borderColor: fb().borderColor,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <UiIcon name={iconName()} size={compact() ? 16 : 20} color={fb().iconColor} />
        </View>
      </If>
      <Text
        style={[
          {
            ...(compact() ? resolveSecondaryTextStyle(theme()) : resolveReadingTextStyle(theme())),
            color: fb().hostTextColor,
            fontWeight: FONT_WEIGHTS.medium,
            textAlign: 'center',
            maxWidth: compact() ? 220 : 380,
          },
          { userSelect: 'text' },
        ]}
      >
        {props.title}
      </Text>
      <If when={Boolean(props.detail)}>
        <Text
          style={[
            {
              ...resolveSecondaryTextStyle(theme()),
              color: fb().hostMutedColor,
              textAlign: 'center',
              maxWidth: compact() ? 220 : 380,
            },
            { userSelect: 'text' },
          ]}
        >
          {props.detail}
        </Text>
      </If>
      <If when={resolvedActions().length > 0}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'center',
            gap: 8,
            flexWrap: 'wrap',
          }}
        >
          <Each of={resolvedActions()} key={(item) => item.label}>
            {(item) => (
              <Button
                emphasis="default"
                surface={fb().hostSurface}
                fill={fb().containerBg}
                accessibilityLabel={item().label}
                disabled={item().disabled}
                onPress={() => item().onPress()}
                style={{
                  ...resolveControlStyle(theme()),
                  minHeight: compact() ? 28 : 32,
                  height: compact() ? 28 : 32,
                  paddingHorizontal: 12,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(theme(), PILL),
                  justifyContent: 'center',
                  alignItems: 'center',
                  borderWidth: theme().terminal ? 0 : theme().geometry.lineWidth,
                  borderColor: fb().oppositePolarity ? fb().borderColor : theme().colors.line,
                  backgroundColor: fb().containerBg,
                }}
                hoverStyle={{ backgroundColor: fb().hoverBackgroundColor }}
                activeStyle={{ backgroundColor: fb().pressBackgroundColor }}
                focusStyle={resolveFocusRingStyle(theme())}
                disabledStyle={resolveDisabledStyle(theme())}
              >
                <Text
                  style={{
                    ...resolveSecondaryTextStyle(theme()),
                    fontWeight: item().primary ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                    color: item().primary ? fb().actionPrimaryColor : fb().actionSecondaryColor,
                  }}
                >
                  {item().label}
                </Text>
              </Button>
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}

/**
 * Mode C2: Compact inline callout strip inside a pane/list/dialog that already shows content.
 */
export function InlineCallout(props: {
  tone?: FeedbackTone;
  surface?: 'panel' | 'chrome';
  icon?: string;
  message: string;
  detail?: string;
  action?: RegionFeedbackAction;
  secondaryAction?: RegionFeedbackAction;
  onDismiss?: () => void;
  dismissLabel?: string;
  style?: ViewStyle;
}) {
  const theme = () => useResolvedTheme();
  const tone = () => props.tone ?? 'danger';
  const surface = () => props.surface ?? 'panel';
  const fb = () => resolveFeedbackSurfaceRecipe(theme(), surface(), tone());
  const iconName = () => props.icon ?? toneIcon(tone());
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
        paddingHorizontal: theme().terminal ? 8 : 10,
        paddingVertical: theme().terminal ? 4 : 6,
        borderRadius: resolveThemeNominalRadius(theme(), 8),
        ...(theme().terminal
          ? {}
          : {
              backgroundColor: fb().containerBg,
              borderWidth: theme().geometry.lineWidth,
              borderColor: fb().borderColor,
            }),
        ...props.style,
      }}
    >
      <View style={{ flexShrink: 0 }}>
        <UiIcon name={iconName()} size={14} color={fb().iconColor} />
      </View>
      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
        <Text
          style={[
            { ...resolveSecondaryTextStyle(theme()), color: fb().messageColor },
            { userSelect: 'text' },
          ]}
        >
          {props.message}
        </Text>
        <If when={Boolean(props.detail)}>
          <Text
            style={[
              { ...resolveSecondaryTextStyle(theme()), color: fb().detailColor },
              { userSelect: 'text' },
            ]}
          >
            {props.detail}
          </Text>
        </If>
      </View>
      <If when={props.secondaryAction !== undefined}>
        <CompactFeedbackButton
          surface={surface()}
          tone={tone()}
          label={props.secondaryAction!.label}
          primary={props.secondaryAction!.primary}
          disabled={props.secondaryAction!.disabled}
          onPress={props.secondaryAction!.onPress}
        />
      </If>
      <If when={props.action !== undefined}>
        <CompactFeedbackButton
          surface={surface()}
          tone={tone()}
          label={props.action!.label}
          primary={props.action!.primary ?? true}
          disabled={props.action!.disabled}
          onPress={props.action!.onPress}
        />
      </If>
      <If when={props.onDismiss !== undefined}>
        <CompactDismissButton
          surface={surface()}
          tone={tone()}
          label={props.dismissLabel}
          onPress={props.onDismiss!}
        />
      </If>
    </View>
  );
}

/**
 * What the composer docks above its field: on the desktop, the band of its tray
 * (`resolveComposerTrayStyle`) between the tray's line and the field.
 * Shared by Conversations (ComposerDetails) and Rooms (RoomComposer).
 */
export function ComposerShelf(props: {
  /** Unused: the desktop shelf is the composer tray's band, the terminal's a card of its own. */
  inset?: number;
  accessibilityLabel?: string;
  style?: ViewStyle;
  children: JSX.Element;
}) {
  const theme = () => useResolvedTheme();
  return (
    <View
      accessibilityLabel={props.accessibilityLabel}
      style={{
        minHeight: 0,
        flexShrink: 1,
        overflow: 'hidden',
        ...(theme().terminal
          ? {
              backgroundColor: theme().colors.surface,
              marginBottom: 16,
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.line,
              borderRadius: resolveThemeNominalRadius(theme(), 12),
            }
          : {
              // The band of the composer's tray above its field: no fill or line of its own.
              marginBottom: COMPOSER_TRAY_INSET,
            }),
        ...props.style,
      }}
    >
      {props.children}
    </View>
  );
}

/** A single compact status/action row inside a ComposerShelf. */
export function ComposerShelfRow(props: {
  tone?: FeedbackTone;
  icon?: string;
  message: string;
  detail?: string;
  divided?: boolean;
  action?: RegionFeedbackAction;
  secondaryAction?: RegionFeedbackAction;
  onDismiss?: () => void;
  dismissLabel?: string;
}) {
  const theme = () => useResolvedTheme();
  const tone = () => props.tone ?? 'info';
  const fb = () => resolveFeedbackSurfaceRecipe(theme(), 'panel', tone());
  const iconName = () => props.icon ?? toneIcon(tone());
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
        paddingHorizontal: 12,
        paddingVertical: 7,
        flexShrink: 0,
        ...(props.divided
          ? { borderBottomWidth: 1, borderBottomColor: theme().colors.lineSoft }
          : {}),
      }}
    >
      <View style={{ flexShrink: 0 }}>
        <UiIcon name={iconName()} size={14} color={fb().iconColor} />
      </View>
      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
        <Text
          style={[
            { ...resolveSecondaryTextStyle(theme()), color: fb().messageColor },
            { userSelect: 'text' },
          ]}
        >
          {props.message}
        </Text>
        <If when={Boolean(props.detail)}>
          <Text
            style={[
              { ...resolveSecondaryTextStyle(theme()), color: fb().detailColor },
              { numberOfLines: 2, userSelect: 'text' },
            ]}
          >
            {props.detail}
          </Text>
        </If>
      </View>
      <If when={props.secondaryAction !== undefined}>
        <CompactFeedbackButton
          surface="panel"
          tone={tone()}
          label={props.secondaryAction!.label}
          primary={props.secondaryAction!.primary}
          disabled={props.secondaryAction!.disabled}
          onPress={props.secondaryAction!.onPress}
        />
      </If>
      <If when={props.action !== undefined}>
        <CompactFeedbackButton
          surface="panel"
          tone={tone()}
          label={props.action!.label}
          primary={props.action!.primary ?? true}
          disabled={props.action!.disabled}
          onPress={props.action!.onPress}
        />
      </If>
      <If when={props.onDismiss !== undefined}>
        <CompactDismissButton
          surface="panel"
          tone={tone()}
          label={props.dismissLabel}
          onPress={props.onDismiss!}
        />
      </If>
    </View>
  );
}
