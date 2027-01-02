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

import { Text, type JSX, type TextStyle, type ViewStyle } from 'nsh';
import {
  FONT_WEIGHTS,
  PILL,
  Tab,
  Tabs,
  resolveDisabledStyle,
  resolveFocusRingStyle,
  resolveInteractiveTransition,
  resolveThemeNominalRadius,
  resolveViewSegmentRecipe,
  useResolvedTheme,
  type SurfaceLevel,
} from '@maka-agent/ui';

export function ViewSegmentGroup(props: {
  children: JSX.Element;
  accessibilityLabel?: string;
  surface?: SurfaceLevel;
  style?: ViewStyle;
}) {
  const theme = () => useResolvedTheme();
  const recipe = () => resolveViewSegmentRecipe(theme(), props.surface ?? 'panel');
  return (
    <Tabs
      variant="pill"
      surface={props.surface ?? 'panel'}
      orientation="horizontal"
      accessibilityLabel={props.accessibilityLabel}
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 2,
        padding: 2,
        borderRadius: recipe().trackBorderRadius,
        backgroundColor: recipe().trackBackgroundColor,
        ...props.style,
      }}
      indicatorStyle={{
        top: 2,
        bottom: 2,
        ...recipe().thumbStyle,
        borderRadius: resolveThemeNominalRadius(theme(), PILL),
      }}
    >
      {props.children}
    </Tabs>
  );
}

export function ViewSegment(props: {
  testID?: string;
  label: string;
  selected: boolean;
  disabled?: boolean;
  surface?: SurfaceLevel;
  onPress: () => void;
  style?: ViewStyle;
  textStyle?: TextStyle;
}) {
  const theme = () => useResolvedTheme();
  const recipe = () => resolveViewSegmentRecipe(theme(), props.surface ?? 'panel');
  return (
    <Tab
      testID={props.testID}
      accessibilityLabel={props.label}
      selected={props.selected}
      disabled={props.disabled}
      onPress={props.onPress}
      hoverStyle={
        props.selected
          ? { backgroundColor: theme().terminal ? theme().colors.raised : 'transparent' }
          : { backgroundColor: recipe().hoverBackgroundColor }
      }
      activeStyle={
        props.selected
          ? { backgroundColor: theme().terminal ? theme().colors.pressed : 'transparent' }
          : { backgroundColor: recipe().pressBackgroundColor }
      }
      focusVisibleStyle={
        theme().terminal && props.selected
          ? { backgroundColor: theme().colors.pressed }
          : resolveFocusRingStyle(theme())
      }
      disabledStyle={resolveDisabledStyle(theme())}
      style={{
        borderRadius: recipe().segmentBorderRadius,
        justifyContent: 'center',
        backgroundColor: theme().terminal && props.selected ? theme().colors.raised : 'transparent',
        ...resolveInteractiveTransition(theme()),
        ...(props.style ?? { height: 24, paddingHorizontal: 9 }),
      }}
    >
      <Text
        style={{
          color: props.disabled
            ? recipe().disabledTextColor
            : props.selected
              ? recipe().selectedTextColor
              : recipe().unselectedTextColor,
          ...(props.textStyle ?? {
            fontSize: 12,
            lineHeight: 16,
            fontWeight: props.selected ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
            ...(theme().terminal ? {} : { transform: [{ translateY: -0.5 }] }),
          }),
        }}
      >
        {props.label}
      </Text>
    </Tab>
  );
}
