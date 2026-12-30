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
import { FONT_WEIGHTS, proportionalLineHeight, type StatusDotTone } from '../tokens/index.ts';
import { useResolvedTheme } from '../runtime/context.tsx';
import { IconButton } from '../components/Button.tsx';
import { StatusDot } from '../components/Indicators.tsx';
import { Divider, Section } from '../components/Layout.tsx';
import { PatternActionBar, TaskPatternScope } from './actionScope.tsx';
import {
  filterVisibleInspectorGroups,
  type InspectorPropertyGroup,
  type SinglePrimaryCtaPolicy,
  type SinglePrimaryCtaViolation,
  type TaskAction,
} from './logic.ts';
import { resolveInspectorRecipe, toControlSurface, type PatternSurface } from './recipes.ts';

export type InspectorPatternProps = {
  readonly title: string;
  readonly subtitle?: string;
  readonly surface?: PatternSurface;
  readonly statusTone?: StatusDotTone;
  readonly statusLabel?: string;
  readonly headerLeading?: JSX.Element;
  readonly headerTrailing?: JSX.Element;
  readonly onClose?: () => void;
  readonly closeLabel?: string;
  readonly groups?: readonly InspectorPropertyGroup[];
  readonly actions?: readonly TaskAction[];
  readonly primaryCtaPolicy?: SinglePrimaryCtaPolicy;
  readonly onPrimaryCtaViolation?: (violation: SinglePrimaryCtaViolation) => void;
  readonly testID?: string;
  readonly headerTestID?: string;
  readonly style?: ViewStyle;
  readonly children?: JSX.Element;
};

/**
 * Layer 4 Inspector Task Pattern built on Maka's canonical `36 pt` header slot and `28x28 pt`
 * header control ruler, grouped semantic key-value sections, status indicator, and footer action bar.
 */
export function InspectorPattern(props: InspectorPatternProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const surface = () => props.surface ?? 'panel';
  const recipe = () => resolveInspectorRecipe(theme(), surface());
  const titleSize = () => theme().typography.fontSizes.body;
  const subSize = () => theme().typography.fontSizes.small;
  const labelSize = () => theme().typography.fontSizes.small;
  const valueSize = () => theme().typography.fontSizes.secondary;
  const visibleGroups = () => filterVisibleInspectorGroups(props.groups ?? []);

  return (
    <TaskPatternScope
      pattern="InspectorPattern"
      primaryCtaPolicy={props.primaryCtaPolicy}
      onPrimaryCtaViolation={props.onPrimaryCtaViolation}
    >
      <View
        testID={props.testID}
        role="region"
        accessibilityLabel={props.title}
        style={[
          {
            backgroundColor: recipe().backgroundColor,
            gap: 12,
          },
          props.style,
        ]}
      >
        <View style={{ gap: 6 }}>
          <View
            testID={props.headerTestID ?? (props.testID ? `${props.testID}-header` : undefined)}
            style={{
              minHeight: recipe().headerHeight,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 8,
            }}
          >
            <If when={props.headerLeading !== undefined}>{props.headerLeading}</If>
            <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                <If when={props.statusTone !== undefined}>
                  <StatusDot tone={props.statusTone} surface={surface()} />
                </If>
                <Text
                  role="header"
                  style={{
                    flex: 1,
                    minWidth: 0,
                    fontSize: titleSize(),
                    lineHeight: proportionalLineHeight(titleSize(), theme().terminal),
                    fontWeight: FONT_WEIGHTS.semibold,
                    color: recipe().titleColor,
                    numberOfLines: 1,
                  }}
                >
                  {props.title}
                </Text>
              </View>
              <If when={Boolean(props.subtitle || props.statusLabel)}>
                <Text
                  style={{
                    fontSize: subSize(),
                    lineHeight: proportionalLineHeight(subSize(), theme().terminal),
                    color: recipe().subtitleColor,
                    numberOfLines: 1,
                  }}
                >
                  {props.statusLabel && props.subtitle
                    ? `${props.statusLabel} · ${props.subtitle}`
                    : (props.statusLabel ?? props.subtitle ?? '')}
                </Text>
              </If>
            </View>
            <If when={props.headerTrailing !== undefined}>{props.headerTrailing}</If>
            <If when={props.onClose !== undefined}>
              <IconButton
                size="sm"
                emphasis="quiet"
                surface={toControlSurface(surface())}
                icon="close"
                iconSize={13}
                label={props.closeLabel ?? 'Close inspector'}
                onPress={props.onClose}
                style={{
                  minWidth: recipe().controlSize,
                  minHeight: recipe().controlSize,
                }}
              />
            </If>
          </View>
          <Divider surface={surface()} />
        </View>

        <If when={visibleGroups().length > 0}>
          <View style={{ gap: 12 }}>
            <Each of={visibleGroups()} key={(group) => group.id}>
              {(group) => (
                <View style={{ gap: 6 }}>
                  <If
                    when={surface() === 'canvas' && Boolean(group().title || group().description)}
                  >
                    <View style={{ gap: 2, paddingHorizontal: 4 }}>
                      <If when={Boolean(group().title)}>
                        <Text
                          role="header"
                          style={{
                            fontSize: labelSize(),
                            lineHeight: proportionalLineHeight(labelSize(), theme().terminal),
                            fontWeight: FONT_WEIGHTS.medium,
                            color: recipe().subtitleColor,
                          }}
                        >
                          {group().title}
                        </Text>
                      </If>
                      <If when={Boolean(group().description)}>
                        <Text
                          style={{
                            fontSize: subSize(),
                            lineHeight: proportionalLineHeight(subSize(), theme().terminal),
                            color: recipe().subtitleColor,
                          }}
                        >
                          {group().description}
                        </Text>
                      </If>
                    </View>
                  </If>
                  <Section
                    title={surface() === 'canvas' ? undefined : group().title}
                    description={surface() === 'canvas' ? undefined : group().description}
                    surface={surface() === 'panel' ? 'group' : 'panel'}
                    bordered={surface() !== 'canvas'}
                    bodyStyle={
                      surface() === 'canvas'
                        ? {
                            backgroundColor: recipe().cardBackgroundColor,
                            borderWidth: theme().geometry.lineWidth,
                            borderColor: recipe().borderColor,
                          }
                        : undefined
                    }
                  >
                    <View>
                      <Each
                        of={group().items}
                        key={(item, idx) => item.id ?? `${item.label}:${idx}`}
                      >
                        {(item, idx) => (
                          <View>
                            <View
                              style={{
                                flexDirection: 'row',
                                alignItems: 'baseline',
                                justifyContent: 'space-between',
                                gap: 12,
                                paddingHorizontal: theme().terminal ? 8 : 12,
                                paddingVertical: theme().terminal ? 6 : 8,
                              }}
                            >
                              <Text
                                style={{
                                  fontSize: labelSize(),
                                  lineHeight: proportionalLineHeight(labelSize(), theme().terminal),
                                  color: recipe().propertyLabelColor,
                                  flexShrink: 0,
                                }}
                              >
                                {item().label}
                              </Text>
                              <Text
                                style={{
                                  flex: 1,
                                  minWidth: 0,
                                  textAlign: 'right',
                                  fontSize: valueSize(),
                                  lineHeight: proportionalLineHeight(valueSize(), theme().terminal),
                                  fontWeight: FONT_WEIGHTS.medium,
                                  fontFamily: item().monospace ? 'monospace' : undefined,
                                  fontVariant: item().tabularNums ? ['tabular-nums'] : undefined,
                                  color: recipe().propertyValueColors[item().tone ?? 'default'],
                                  userSelect: 'text',
                                }}
                              >
                                {item().value}
                              </Text>
                            </View>
                            <If when={idx() < group().items.length - 1}>
                              <Divider surface={surface()} inset={theme().terminal ? 0 : 12} />
                            </If>
                          </View>
                        )}
                      </Each>
                    </View>
                  </Section>
                </View>
              )}
            </Each>
          </View>
        </If>

        <If when={props.children !== undefined}>{props.children}</If>

        <If when={Boolean(props.actions && props.actions.length > 0)}>
          <View style={{ gap: 10 }}>
            <Divider surface={surface()} />
            <PatternActionBar
              pattern="InspectorPattern"
              surface={surface()}
              align="end"
              actions={props.actions ?? []}
              testID={props.testID ? `${props.testID}-actions` : undefined}
            />
          </View>
        </If>
      </View>
    </TaskPatternScope>
  );
}
