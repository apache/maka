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
import { FONT_WEIGHTS, resolveCornerRadius } from '../tokens/index.ts';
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
 * Centered empty/error state region using Look-derived iconography, readable copy width,
 * and orthogonal `Button` actions.
 */
export function EmptyState(props: EmptyStateProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const compact = () => Boolean(props.compact);
  const callout = () =>
    resolveCalloutRecipe(theme(), {
      tone: props.tone ?? 'neutral',
      surface: props.surface ?? 'panel',
    });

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
              ? resolveCornerRadius(theme().look, { kind: 'row' })
              : resolveCornerRadius(theme().look, { kind: 'group' }),
            backgroundColor:
              props.surface === 'canvas'
                ? theme().surfaces.inline.background
                : theme().surfaces.group.background,
            borderWidth: theme().geometry.lineWidth,
            borderColor: theme().colors.lineSoft,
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
          fontSize: compact()
            ? theme().typography.fontSizes.secondary
            : theme().typography.fontSizes.body,
          lineHeight: compact() ? 18 : 20,
          fontWeight: FONT_WEIGHTS.medium,
          color: theme().colors.text,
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
            fontSize: theme().typography.fontSizes.small,
            lineHeight: 17,
            color: theme().colors.muted,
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
 */
export function Callout(props: CalloutProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const recipe = () =>
    resolveCalloutRecipe(theme(), {
      tone: props.tone ?? 'info',
      surface: props.surface ?? 'panel',
    });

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
              fontSize: theme().typography.fontSizes.secondary,
              lineHeight: 18,
              fontWeight: FONT_WEIGHTS.semibold,
              color: recipe().textColor,
            }}
          >
            {props.title}
          </Text>
        </If>
        <Text
          style={{
            fontSize: theme().typography.fontSizes.secondary,
            lineHeight: 18,
            color: props.title ? theme().colors.text : recipe().textColor,
            userSelect: 'text',
          }}
        >
          {props.message}
        </Text>
        <If when={Boolean(props.detail)}>
          <Text
            style={{
              fontSize: theme().typography.fontSizes.small,
              lineHeight: 16,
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
