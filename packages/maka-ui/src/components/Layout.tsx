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

import { LayoutAnimation, reduceMotion, Text, View, type JSX, type ViewStyle } from 'nsh';
import {
  FONT_WEIGHTS,
  MOTION_TOKENS,
  proportionalLineHeight,
  type SurfaceLevel,
} from '../tokens/index.ts';
import { useResolvedTheme } from '../runtime/context.tsx';
import { Button } from './Button.tsx';
import {
  resolveButtonRecipe,
  resolveDividerColor,
  resolveFocusRingStyle,
  resolveListRowDangerRecipe,
} from './recipes.ts';
import { Surface } from './Surface.tsx';

/**
 * Glides layout siblings when a disclosure section opens or folds.
 * No-ops when reduced motion is active.
 */
export function animateDisclosure(): void {
  if (!reduceMotion()) {
    LayoutAnimation.configureNext({
      duration: MOTION_TOKENS.collapse,
      update: { type: 'spring', ...MOTION_TOKENS.weight },
      delete: { type: 'easeOut', property: 'opacity', duration: MOTION_TOKENS.listExit },
    });
  }
}

export type DividerProps = {
  orientation?: 'horizontal' | 'vertical';
  /** Stronger hairline (`colors.line` instead of `colors.lineSoft`). */
  strong?: boolean;
  /** Backing surface context (pass `'canvas'` on dark/custom sidebars for soft hairlines). */
  surface?: SurfaceLevel;
  /** Leading inset in points for inset list dividers. */
  inset?: number;
  style?: ViewStyle;
};

/** 1-line-width semantic hairline divider with surface-aware contrast on dark sidebars. */
export function Divider(props: DividerProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const orientation = () => props.orientation ?? 'horizontal';
  const color = () =>
    resolveDividerColor(theme(), { surface: props.surface, strong: props.strong });
  const thickness = () => theme().geometry.lineWidth;

  return (
    <View
      accessibilityElementsHidden
      style={[
        orientation() === 'horizontal'
          ? {
              height: thickness(),
              backgroundColor: color(),
              ...(props.inset ? { marginStart: props.inset } : {}),
            }
          : {
              width: thickness(),
              alignSelf: 'stretch',
              backgroundColor: color(),
              ...(props.inset ? { marginTop: props.inset } : {}),
            },
        props.style,
      ]}
    />
  );
}

export type SectionProps = {
  title?: string;
  description?: string;
  trailing?: JSX.Element;
  /** Surface tier wrapping the section body (default `'group'`). */
  surface?: Extract<SurfaceLevel, 'group' | 'sheet' | 'panel'>;
  bordered?: boolean;
  padded?: boolean;
  gap?: number;
  testID?: string;
  style?: ViewStyle;
  bodyStyle?: ViewStyle;
  children: JSX.Element;
};

/**
 * Semantic titled section grouping related rows or controls inside a Look-derived surface.
 * Clips rounded body corners so hovered/selected inner rows never bleed past container radii.
 */
export function Section(props: SectionProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const surface = () => props.surface ?? 'group';
  const headerSize = () => theme().typography.fontSizes.secondary;
  const descSize = () => theme().typography.fontSizes.small;

  return (
    <View testID={props.testID} style={[{ gap: 8 }, props.style]}>
      <If when={Boolean(props.title || props.description || props.trailing)}>
        <View style={{ gap: 2, paddingHorizontal: theme().terminal ? 0 : 4 }}>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
            <If when={Boolean(props.title)}>
              <Text
                role="header"
                style={{
                  flex: 1,
                  minWidth: 0,
                  fontSize: headerSize(),
                  lineHeight: proportionalLineHeight(headerSize(), theme().terminal),
                  fontWeight: FONT_WEIGHTS.medium,
                  color: theme().colors.secondary,
                }}
              >
                {props.title}
              </Text>
            </If>
            {props.trailing}
          </View>
          <If when={Boolean(props.description)}>
            <Text
              style={{
                fontSize: descSize(),
                lineHeight: proportionalLineHeight(descSize(), theme().terminal),
                color: theme().colors.muted,
              }}
            >
              {props.description}
            </Text>
          </If>
        </View>
      </If>
      <Surface
        level={surface()}
        bordered={props.bordered ?? surface() !== 'panel'}
        style={{
          overflow: 'hidden',
          ...(props.padded ? { padding: theme().terminal ? 8 : 12 } : {}),
          ...(props.gap !== undefined ? { gap: props.gap } : {}),
          ...props.bodyStyle,
        }}
      >
        {props.children}
      </Surface>
    </View>
  );
}

export type ListRowProps = {
  title: string;
  subtitle?: string;
  leading?: JSX.Element;
  trailing?: JSX.Element;
  onPress?: () => void;
  selected?: boolean;
  disabled?: boolean;
  tone?: 'neutral' | 'danger';
  /** Render a trailing hairline `Divider` below this row. */
  divider?: boolean;
  /** Leading inset for the divider (default 12 in GUI, 0 in terminal). */
  dividerInset?: number;
  accessibilityLabel?: string;
  testID?: string;
  style?: ViewStyle;
};

/**
 * Structured list/settings row supporting both static display and interactive selection
 * with dedicated `selected` semantics (never reusing hover fill), inset focus rings
 * compatible with clipped `Section` containers, and contrast-verified danger tones.
 */
export function ListRow(props: ListRowProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const isDanger = () => props.tone === 'danger';
  const dangerColor = () =>
    props.onPress !== undefined
      ? resolveButtonRecipe(theme(), {
          emphasis: 'subtle',
          tone: 'danger',
          selected: props.selected,
          disabled: props.disabled,
        }).foregroundColor
      : resolveListRowDangerRecipe(theme(), {
          selected: props.selected,
          disabled: props.disabled,
        }).foregroundColor;
  const titleSize = () => theme().typography.fontSizes.body;
  const subSize = () => theme().typography.fontSizes.small;

  const rowContent = () => (
    <View
      style={{
        flex: 1,
        minWidth: 0,
        flexDirection: 'row',
        alignItems: 'center',
        gap: 10,
      }}
    >
      <If when={props.leading !== undefined}>{props.leading}</If>
      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
        <Text
          style={{
            fontSize: titleSize(),
            lineHeight: proportionalLineHeight(titleSize(), theme().terminal),
            fontWeight: props.selected ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
            color: props.disabled
              ? theme().colors.muted
              : isDanger()
                ? dangerColor()
                : theme().colors.text,
            numberOfLines: 1,
            textOverflow: 'ellipsis',
          }}
        >
          {props.title}
        </Text>
        <If when={Boolean(props.subtitle)}>
          <Text
            style={{
              fontSize: subSize(),
              lineHeight: proportionalLineHeight(subSize(), theme().terminal),
              color: theme().colors.muted,
              numberOfLines: 2,
              textOverflow: 'ellipsis',
            }}
          >
            {props.subtitle}
          </Text>
        </If>
      </View>
      <If when={props.trailing !== undefined}>{props.trailing}</If>
    </View>
  );

  const rowPadding = (): ViewStyle => ({
    paddingHorizontal: theme().terminal ? 8 : 12,
    paddingVertical: theme().terminal ? 4 : 8,
    minHeight: theme().terminal ? 24 : 38,
    justifyContent: 'flex-start',
  });

  const rowFocusStyle = (): ViewStyle =>
    resolveFocusRingStyle(theme(), { color: isDanger() ? dangerColor() : undefined });

  return (
    <View>
      <If
        when={props.onPress !== undefined}
        else={
          <View
            testID={props.testID}
            accessibilityLabel={props.accessibilityLabel ?? props.title}
            style={[
              rowPadding(),
              {
                flexDirection: 'row',
                alignItems: 'center',
                ...(props.selected
                  ? { backgroundColor: theme().surfaces.group.states.selected }
                  : {}),
              },
              props.style,
            ]}
          >
            {rowContent()}
          </View>
        }
      >
        <Button
          testID={props.testID}
          emphasis="subtle"
          tone={props.tone ?? 'neutral'}
          fullWidth
          selected={props.selected}
          disabled={props.disabled}
          accessibilityLabel={props.accessibilityLabel ?? props.title}
          onPress={props.onPress}
          focusVisibleStyle={rowFocusStyle()}
          style={[
            rowPadding(),
            {
              borderRadius: 0,
            },
            props.style,
          ]}
        >
          {rowContent()}
        </Button>
      </If>
      <If when={Boolean(props.divider)}>
        <Divider inset={props.dividerInset ?? (theme().terminal ? 0 : 12)} />
      </If>
    </View>
  );
}
