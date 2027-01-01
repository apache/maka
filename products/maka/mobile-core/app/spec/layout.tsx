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

import { Text, View, token, windowSize, type ViewStyle } from 'nsh';
import { ShimmerText } from '../ui/ThinkingMark';
import type { SpecComponentRegistry } from '../../../workbench/app/spec/runtime';
import { tr } from '../locale';
import { spacing, type } from '../theme/tokens';
import { EmptyState } from '../ui/EmptyState';
import { str, num } from './values';

function gap(value: unknown, fallback = 12) {
  switch (value) {
    case 'none':
      return 0;
    case 'xs':
      return 4;
    case 'sm':
      return 8;
    case 'md':
      return 12;
    case 'lg':
      return 20;
    default:
      return Math.max(0, num(value, fallback));
  }
}
function textColor(color: unknown, variant: unknown) {
  switch (color) {
    case 'accent':
      return token('primary');
    case 'success':
      return token('approval-accepted');
    case 'warning':
      return token('warning-ink');
    case 'danger':
      return token('destructive');
    case 'muted':
    case 'secondary':
      return token('muted-foreground');
    default:
      return token(
        variant === 'muted' || variant === 'caption' ? 'muted-foreground' : 'foreground',
      );
  }
}
const rule = () => ({ height: spacing.hairline, backgroundColor: token('separator') });
const panel = () => ({ backgroundColor: token('inline-card'), borderRadius: spacing.groupRadius });
export const layout = {
  Card: ({ props: p, renderSlot, children }) => (
    <View
      style={{
        ...panel(),
        borderWidth: spacing.hairline,
        borderColor: token('separator'),
        padding: gap(p().padding, 14),
        gap: 12,
        minWidth: 0,
      }}
    >
      <If when={str(p().title)}>
        <Text style={{ ...type.headline, color: token('foreground') }}>{str(p().title)}</Text>
      </If>
      <If when={str(p().description ?? p().subtitle)}>
        {(description) => (
          <Text style={{ ...type.subheadline, color: token('muted-foreground') }}>
            {description()}
          </Text>
        )}
      </If>
      {renderSlot('header')}
      {children()}
      {renderSlot('footer')}
    </View>
  ),
  Stack: ({ props: p, children }) => (
    <View
      style={{
        minWidth: 0,
        flexDirection: p().direction === 'horizontal' ? 'row' : 'column',
        gap: gap(p().gap, 10),
        flexWrap: p().wrap ? 'wrap' : 'nowrap',
        alignItems:
          p().align === 'start'
            ? 'flex-start'
            : p().align === 'end'
              ? 'flex-end'
              : p().align === 'baseline'
                ? 'baseline'
                : p().align === 'center'
                  ? 'center'
                  : 'stretch',
        justifyContent:
          p().justify === 'between'
            ? 'space-between'
            : p().justify === 'around'
              ? 'space-around'
              : p().justify === 'end'
                ? 'flex-end'
                : p().justify === 'center'
                  ? 'center'
                  : 'flex-start',
      }}
    >
      {children()}
    </View>
  ),
  Grid: ({ props: p, children }) => {
    const cols = () =>
      Math.min(windowSize().width < 600 ? 2 : 6, Math.max(1, Math.round(num(p().columns, 2))));
    return (
      <View
        style={{
          minWidth: 0,
          display: 'grid',
          gridTemplateColumns: 'repeat(' + cols() + ', minmax(0, 1fr))',
          gap: gap(p().gap),
        }}
      >
        {children()}
      </View>
    );
  },
  Box: ({ props: p, children }) => (
    <View
      style={{
        ...(p().bordered ? panel() : {}),
        minWidth: 0,
        flexDirection: p().direction === 'row' ? 'row' : 'column',
        gap: gap(p().gap, 8),
        padding: gap(p().padding, 0),
        paddingHorizontal: p().paddingX == null ? undefined : num(p().paddingX),
        paddingVertical: p().paddingY == null ? undefined : num(p().paddingY),
        alignItems: p().alignItems as ViewStyle['alignItems'],
        justifyContent: p().justifyContent as ViewStyle['justifyContent'],
        flexGrow: num(p().grow),
      }}
    >
      {children()}
    </View>
  ),
  Spacer: ({ props: p }) => (
    <View
      style={
        p().flex
          ? { flex: 1 }
          : { height: Math.min(480, gap(p().size)), width: Math.min(480, gap(p().size)) }
      }
    />
  ),
  Newline: ({ props: p }) => (
    <View style={{ height: 12 * Math.min(40, Math.max(1, num(p().count, 1))) }} />
  ),
  Separator: ({ props: p }) => (
    <View
      style={
        p().orientation === 'vertical'
          ? { width: spacing.hairline, alignSelf: 'stretch', backgroundColor: token('separator') }
          : rule()
      }
    />
  ),
  Divider: ({ props: p }) => (
    <View style={{ flexDirection: 'row', gap: 8, alignItems: 'center' }}>
      <View style={{ ...rule(), flex: 1 }} />
      <If when={str(p().title)}>
        {(title) => (
          <>
            <Text style={{ ...type.caption, color: token('muted-foreground') }}>{title()}</Text>
            <View style={{ ...rule(), flex: 1 }} />
          </>
        )}
      </If>
    </View>
  ),
  Heading: ({ props: p }) => (
    <Text
      style={{ ...(p().level === 'h1' ? type.title2 : type.headline), color: token('foreground') }}
    >
      {str(p().text)}
    </Text>
  ),
  Text: ({ props: p }) => (
    <Text
      style={{
        ...(p().variant === 'code'
          ? type.mono
          : p().variant === 'caption' || p().variant === 'muted'
            ? type.footnote
            : type.body),
        color: textColor(p().color, p().variant),
        fontWeight: p().bold ? '600' : undefined,
        fontStyle: p().italic ? 'italic' : undefined,
        textAlign: p().align as 'left' | 'right' | 'center',
        numberOfLines: p().truncate ? 1 : undefined,
      }}
    >
      {String(p().text ?? '')}
    </Text>
  ),
  Avatar: ({ props: p }) => {
    const size = () => (p().size === 'sm' ? 24 : p().size === 'lg' ? 40 : 32);
    return (
      <View
        accessibilityLabel={str(p().name)}
        style={{
          width: size(),
          height: size(),
          alignItems: 'center',
          justifyContent: 'center',
          borderRadius: spacing.pillRadius,
          backgroundColor: token('primary-tint'),
        }}
      >
        <Text style={{ ...type.caption, color: token('primary') }}>
          {str(p().name)
            .trim()
            .split(/\s+/)
            .slice(0, 2)
            .map((word) => Array.from(word)[0])
            .join('')
            .toUpperCase()}
        </Text>
      </View>
    );
  },
  Skeleton: ({ props: p }) => (
    <View style={{ gap: 6 }}>
      <Each
        of={Array.from({ length: Math.min(8, Math.max(1, num(p().lines, 2))) }, (_, i) => i)}
        key={(i) => String(i)}
      >
        {() => (
          <View style={{ ...panel(), height: Math.min(480, Math.max(0, num(p().height, 14))) }} />
        )}
      </Each>
    </View>
  ),
  Spinner: ({ props: p }) => (
    <ShimmerText style={type.footnote} text={str(p().label) || tr('Loading…')} />
  ),
  EmptyState: ({ props: p, children }) => (
    <EmptyState compact icon="photo" title={str(p().title)} subtitle={str(p().description)}>
      {children()}
    </EmptyState>
  ),
} satisfies SpecComponentRegistry;
