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

import { Text, View, type JSX, type ViewStyle } from 'nsh';
import { FONT_WEIGHTS, proportionalLineHeight } from '../tokens/index.ts';
import { resolveThemeCornerRadius } from '../runtime/contract.ts';
import { UiIcon, useResolvedTheme } from '../runtime/context.tsx';
import { Button, IconButton } from './Button.tsx';
import {
  resolveCalloutRecipe,
  type ButtonEmphasis,
  type ButtonTone,
  type CalloutTone,
} from './recipes.ts';

export type FeedbackAction = {
  readonly label: string;
  readonly onPress: () => void;
  readonly emphasis?: ButtonEmphasis;
  readonly tone?: ButtonTone;
  readonly disabled?: boolean;
  readonly loading?: boolean;
  readonly icon?: string;
};

export type EmptyStateProps = {
  title: string;
  description?: string;
  tone?: CalloutTone;
  icon?: string;
  compact?: boolean;
  surface?: 'panel' | 'canvas';
  actions?: readonly FeedbackAction[];
  style?: ViewStyle;
  testID?: string;
};

/**
 * Centered empty/error state region using surface-scoped foregrounds (supporting mixed-polarity
 * dark sidebars via `surface="canvas"`), readable copy width, and orthogonal `Button` actions.
 */
export function EmptyState(props: EmptyStateProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const compact = () => Boolean(props.compact);
  const surface = () => props.surface ?? 'panel';
  const callout = () =>
    resolveCalloutRecipe(theme(), {
      tone: props.tone ?? 'neutral',
      surface: surface(),
    });
  const titleSize = () =>
    compact() ? theme().typography.fontSizes.secondary : theme().typography.fontSizes.body;
  const descSize = () => theme().typography.fontSizes.small;

  return (
    <View
      testID={props.testID}
      style={[
        {
          flex: 1,
          minHeight: 0,
          justifyContent: 'center',
          alignItems: 'center',
          padding: compact() ? 16 : 32,
          gap: compact() ? 8 : 12,
        },
        props.style,
      ]}
    >
      <If when={!theme().terminal}>
        <View
          style={{
            width: compact() ? 36 : 48,
            height: compact() ? 36 : 48,
            borderRadius: compact()
              ? resolveThemeCornerRadius(theme(), { kind: 'row' })
              : resolveThemeCornerRadius(theme(), { kind: 'group' }),
            backgroundColor: callout().iconBoxBackgroundColor,
            borderWidth: theme().geometry.lineWidth,
            borderColor: callout().iconBoxBorderColor,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <UiIcon
            name={props.icon ?? callout().defaultIcon}
            size={compact() ? 16 : 20}
            color={() => callout().accentColor}
          />
        </View>
      </If>
      <Text
        style={{
          fontSize: titleSize(),
          lineHeight: proportionalLineHeight(titleSize(), theme().terminal),
          fontWeight: FONT_WEIGHTS.medium,
          color: callout().titleColor,
          textAlign: 'center',
          maxWidth: compact() ? 240 : 380,
          userSelect: 'text',
        }}
      >
        {props.title}
      </Text>
      <If when={Boolean(props.description)}>
        <Text
          style={{
            fontSize: descSize(),
            lineHeight: proportionalLineHeight(descSize(), theme().terminal),
            color: callout().detailColor,
            textAlign: 'center',
            maxWidth: compact() ? 240 : 380,
            userSelect: 'text',
          }}
        >
          {props.description}
        </Text>
      </If>
      <If when={Boolean(props.actions && props.actions.length > 0)}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'center',
            flexWrap: 'wrap',
            gap: 8,
          }}
        >
          <Each of={props.actions ?? []} key={(item) => item.label}>
            {(item) => (
              <Button
                label={item().label}
                emphasis={item().emphasis ?? 'default'}
                tone={item().tone ?? 'neutral'}
                surface={surface()}
                icon={item().icon}
                disabled={item().disabled}
                loading={item().loading}
                size={compact() ? 'sm' : 'md'}
                onPress={item().onPress}
              />
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}

export type CalloutProps = {
  tone?: CalloutTone;
  surface?: 'panel' | 'canvas';
  icon?: string;
  title?: string;
  message: string;
  detail?: string;
  action?: FeedbackAction;
  secondaryAction?: FeedbackAction;
  onDismiss?: () => void;
  dismissLabel?: string;
  testID?: string;
  style?: ViewStyle;
};

/**
 * Compact inline callout strip for contextual notices, warnings, and in-place error recovery.
 * Resolves surface-scoped foregrounds for both `panel` and dark/custom `canvas` sidebars.
 */
export function Callout(props: CalloutProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const surface = () => props.surface ?? 'panel';
  const recipe = () =>
    resolveCalloutRecipe(theme(), {
      tone: props.tone ?? 'info',
      surface: surface(),
    });
  const bodySize = () => theme().typography.fontSizes.secondary;
  const detailSize = () => theme().typography.fontSizes.small;

  return (
    <View
      testID={props.testID}
      role={props.tone === 'danger' || props.tone === 'warning' ? 'alert' : 'status'}
      style={[
        {
          flexDirection: 'row',
          alignItems: 'flex-start',
          gap: 10,
          paddingHorizontal: theme().terminal ? 8 : 12,
          paddingVertical: theme().terminal ? 6 : 10,
          backgroundColor: recipe().backgroundColor,
          borderWidth: recipe().borderWidth,
          borderColor: recipe().borderColor,
          borderRadius: recipe().borderRadius,
        },
        props.style,
      ]}
    >
      <View style={{ paddingTop: 2, flexShrink: 0 }}>
        <UiIcon
          name={props.icon ?? recipe().defaultIcon}
          size={14}
          color={() => recipe().accentColor}
        />
      </View>
      <View style={{ flex: 1, minWidth: 0, gap: 4 }}>
        <If when={Boolean(props.title)}>
          <Text
            style={{
              fontSize: bodySize(),
              lineHeight: proportionalLineHeight(bodySize(), theme().terminal),
              fontWeight: FONT_WEIGHTS.semibold,
              color: recipe().textColor,
            }}
          >
            {props.title}
          </Text>
        </If>
        <Text
          style={{
            fontSize: bodySize(),
            lineHeight: proportionalLineHeight(bodySize(), theme().terminal),
            color: props.title ? recipe().titleColor : recipe().textColor,
            userSelect: 'text',
          }}
        >
          {props.message}
        </Text>
        <If when={Boolean(props.detail)}>
          <Text
            style={{
              fontSize: detailSize(),
              lineHeight: proportionalLineHeight(detailSize(), theme().terminal),
              color: recipe().detailColor,
              userSelect: 'text',
            }}
          >
            {props.detail}
          </Text>
        </If>
        <If when={Boolean(props.action || props.secondaryAction)}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              flexWrap: 'wrap',
              gap: 8,
              paddingTop: 4,
            }}
          >
            <If when={props.action !== undefined}>
              <Button
                size="sm"
                surface={surface()}
                label={props.action!.label}
                emphasis={props.action!.emphasis ?? 'default'}
                tone={props.action!.tone ?? (props.tone === 'danger' ? 'danger' : 'neutral')}
                icon={props.action!.icon}
                disabled={props.action!.disabled}
                loading={props.action!.loading}
                onPress={props.action!.onPress}
              />
            </If>
            <If when={props.secondaryAction !== undefined}>
              <Button
                size="sm"
                surface={surface()}
                label={props.secondaryAction!.label}
                emphasis={props.secondaryAction!.emphasis ?? 'quiet'}
                tone={props.secondaryAction!.tone ?? 'neutral'}
                icon={props.secondaryAction!.icon}
                disabled={props.secondaryAction!.disabled}
                loading={props.secondaryAction!.loading}
                onPress={props.secondaryAction!.onPress}
              />
            </If>
          </View>
        </If>
      </View>
      <If when={props.onDismiss !== undefined}>
        <IconButton
          size="sm"
          surface={surface()}
          emphasis="quiet"
          icon="close"
          iconSize={12}
          label={props.dismissLabel ?? 'Dismiss'}
          onPress={props.onDismiss}
        />
      </If>
    </View>
  );
}
