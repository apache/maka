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

import { fontScale, Text, View, token, type JSX } from 'nsh';
import { motion, spacing, type } from '../theme/tokens';
import { Icon } from './Icon';

export function GroupHeader(props: { title: string; trailing?: JSX.Element; variant?: 'glass' }) {
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
        paddingHorizontal: spacing.pageX + 16,
        marginBottom: 6,
      }}
    >
      <Text
        role="header"
        style={{
          ...type.footnote,
          flex: 1,
          minWidth: 0,
          fontWeight: '500',
          color: token(props.variant === 'glass' ? 'glass-muted' : 'muted-foreground'),
        }}
      >
        {props.title}
      </Text>
      <If when={props.trailing}>{props.trailing}</If>
    </View>
  );
}

export function GroupFooter(props: { text: string; variant?: 'glass' }) {
  return (
    <View
      style={{
        paddingHorizontal: spacing.pageX + 16,
        marginTop: 6,
      }}
    >
      <Text
        style={{
          ...type.footnote,
          color: token(props.variant === 'glass' ? 'glass-muted' : 'muted-foreground'),
        }}
      >
        {props.text}
      </Text>
    </View>
  );
}

export function GroupDivider(props: { inset?: number }) {
  return (
    <View style={{ paddingLeft: props.inset ?? 16 }}>
      <View
        style={{
          height: spacing.hairline,
          backgroundColor: token('separator'),
        }}
      />
    </View>
  );
}

/**
 * Apple HIG Inset-Grouped container: pure surface over grouped-bg,
 * continuous 12pt corner radius, zero outer border.
 */
export function InsetGroup(props: {
  header?: string;
  headerTrailing?: JSX.Element;
  footer?: string;
  elevated?: boolean;
  variant?: 'glass';
  children?: JSX.Element;
}) {
  return (
    <View style={{ marginBottom: spacing.sectionGap }}>
      <If when={props.header}>
        <GroupHeader
          title={props.header!}
          trailing={props.headerTrailing}
          variant={props.variant}
        />
      </If>
      <View
        style={{
          marginHorizontal: spacing.pageX,
          borderRadius: spacing.groupRadius,
          borderCurve: 'continuous',
          backgroundColor: props.elevated ? token('surface-elevated') : token('surface'),
          overflow: 'hidden',
        }}
      >
        {props.children}
      </View>
      <If when={props.footer}>
        <GroupFooter text={props.footer!} variant={props.variant} />
      </If>
    </View>
  );
}

export function GroupRow(props: {
  sharedElement?: string;
  first?: boolean;
  leading?: JSX.Element;
  title: string;
  subtitle?: string;
  multiline?: boolean;
  tabular?: boolean;
  value?: string;
  trailing?: JSX.Element;
  chevron?: boolean;
  selected?: boolean;
  variant?: 'glass';
  tone?: 'default' | 'primary' | 'destructive';
  disabled?: boolean;
  dimTrailing?: boolean;
  divider?: boolean;
  dividerInset?: number;
  accessible?: boolean;
  accessibilityLabel?: string;
  accessibilityActions?: { name: string; label: string }[];
  onAccessibilityAction?: (event: { actionName: string }) => void;
  testID?: string;
  onPress?: () => void;
}) {
  const titleColor = () => {
    if (props.tone === 'primary') return token('primary');
    if (props.tone === 'destructive') return token('destructive');
    return token('foreground');
  };

  const accessoryColor = () =>
    token(props.variant === 'glass' ? 'glass-muted' : 'muted-foreground');
  const value = () => {
    const text = [props.value, props.subtitle].filter(Boolean).join(' · ');
    return text ? { text } : undefined;
  };
  const hasLeading = () => props.leading !== undefined;
  const inset = () => props.dividerInset ?? (hasLeading() ? 56 : 16);

  const stacked = () => props.multiline && props.value && fontScale() >= 1.3;
  const dimRow = () => Boolean(props.disabled && props.dimTrailing !== false);
  const dimContent = () => Boolean(props.disabled && props.dimTrailing === false);
  const rowContent = (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        minHeight: props.subtitle ? 56 : spacing.rowMinHeight,
        paddingHorizontal: 16,
        paddingVertical: props.subtitle ? 10 : 11,
        gap: 12,
        opacity: dimRow() ? 0.45 : 1,
      }}
    >
      <If when={hasLeading()}>
        <View
          style={{
            width: 28,
            alignItems: 'center',
            justifyContent: 'center',
            opacity: dimContent() ? 0.45 : 1,
          }}
        >
          {props.leading}
        </View>
      </If>
      <View style={{ flex: 1, minWidth: 0, gap: 2, opacity: dimContent() ? 0.45 : 1 }}>
        <Text
          style={{
            ...type.body,
            ...(props.tabular ? { fontVariant: ['tabular-nums'] as const } : {}),
            fontWeight: props.tone === 'primary' ? '500' : '400',
            color: titleColor(),
            numberOfLines: props.multiline ? undefined : 1,
            textOverflow: 'ellipsis',
          }}
        >
          {props.title}
        </Text>
        <If when={props.subtitle}>
          <Text
            style={{
              ...type.footnote,
              ...(props.tabular ? { fontVariant: ['tabular-nums'] as const } : {}),
              color: accessoryColor(),
              numberOfLines: props.multiline ? undefined : 2,
              textOverflow: 'ellipsis',
            }}
          >
            {props.subtitle}
          </Text>
        </If>
        <If when={stacked()}>
          <Text style={{ ...type.footnote, color: accessoryColor() }}>{props.value}</Text>
        </If>
      </View>
      <If when={props.value && !stacked()}>
        <Text
          style={{
            ...type.body,
            color: accessoryColor(),
            maxWidth: 150,
            textAlign: 'right',
            numberOfLines: 1,
            textOverflow: 'ellipsis',
            opacity: dimContent() ? 0.45 : 1,
          }}
        >
          {props.value}
        </Text>
      </If>
      <If when={props.trailing}>{props.trailing}</If>
      <If when={props.chevron}>
        <View style={{ opacity: dimContent() ? 0.45 : 1 }}>
          <Icon
            name="chevronRight"
            color={props.variant === 'glass' ? accessoryColor() : token('tertiary-foreground')}
            size={16}
            strokeWidth={2.1}
          />
        </View>
      </If>
    </View>
  );

  return (
    <View
      sharedElement={props.sharedElement}
      style={
        props.sharedElement
          ? {
              backgroundColor: token('surface'),
              overflow: 'hidden',
              borderCurve: 'continuous',
              borderTopLeftRadius: props.first ? spacing.groupRadius : 0,
              borderTopRightRadius: props.first ? spacing.groupRadius : 0,
              borderBottomLeftRadius: props.divider ? 0 : spacing.groupRadius,
              borderBottomRightRadius: props.divider ? 0 : spacing.groupRadius,
            }
          : undefined
      }
    >
      <If
        when={props.onPress && !props.disabled}
        else={
          <View
            testID={props.testID}
            accessible={props.accessible}
            accessibilityActions={props.accessibilityActions}
            onAccessibilityAction={props.onAccessibilityAction}
            accessibilityState={{
              selected: props.selected,
              disabled: props.disabled,
            }}
            accessibilityValue={props.accessible === false ? undefined : value()}
            accessibilityLabel={
              props.accessible === false ? undefined : (props.accessibilityLabel ?? props.title)
            }
          >
            {rowContent}
          </View>
        }
      >
        <View
          role="button"
          testID={props.testID}
          accessibilityLabel={props.accessibilityLabel ?? props.title}
          accessibilityState={{ selected: props.selected }}
          accessibilityActions={props.accessibilityActions}
          onAccessibilityAction={props.onAccessibilityAction}
          accessibilityValue={value()}
          onPress={props.onPress}
          class={`active:bg-row-pressed transition-colors duration-${motion.release} motion-reduce:transition-none`}
          activeStyle={
            props.variant === 'glass' ? { backgroundColor: token('glass-action-bg') } : undefined
          }
        >
          {rowContent}
        </View>
      </If>
      <If when={props.divider}>
        <GroupDivider inset={inset()} />
      </If>
    </View>
  );
}
