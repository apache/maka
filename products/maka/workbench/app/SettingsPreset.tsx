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

import { type JSX, Text, View } from 'nsh';
import {
  Button,
  proportionalLineHeight,
  resolveThemeCornerRadius,
  useResolvedTheme,
} from '@maka-agent/ui';

export function SettingsPresetGrid(props: { children: JSX.Element }) {
  return (
    <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 12, padding: 12 }}>
      {props.children}
    </View>
  );
}

export function SettingsPreset(props: {
  label: string;
  selected: boolean;
  disabled?: boolean;
  help?: string;
  onPress(): void;
  children: JSX.Element;
}) {
  const theme = () => useResolvedTheme();
  const outerRadius = () =>
    theme().terminal ? 0 : resolveThemeCornerRadius(theme(), { kind: 'group' });
  const innerRadius = () =>
    theme().terminal
      ? 0
      : resolveThemeCornerRadius(theme(), { kind: 'concentric', outer: outerRadius(), inset: 4 });
  const groupFg = () => theme().surfaces.group.foregrounds;
  const labelSize = () => theme().typography.fontSizes.secondary;
  return (
    <Button
      emphasis="quiet"
      surface="group"
      accessibilityLabel={props.label}
      tooltip={props.help}
      selected={props.selected}
      disabled={props.disabled}
      onPress={props.onPress}
      style={{
        width: 120,
        paddingHorizontal: 4,
        paddingVertical: 4,
        borderRadius: outerRadius(),
        backgroundColor: 'transparent',
        alignItems: 'center',
        justifyContent: 'center',
      }}
    >
      <View
        style={{
          flexDirection: 'column',
          alignItems: 'center',
          gap: 6,
          width: 112,
          pointerEvents: 'none',
        }}
      >
        <View
          style={{
            width: 112,
            height: 72,
            borderRadius: innerRadius(),
            overflow: 'hidden',
            borderWidth: 2,
            borderColor: props.selected ? theme().colors.accent : theme().colors.line,
          }}
        >
          {props.children}
        </View>
        <Text
          style={{
            fontSize: labelSize(),
            lineHeight: proportionalLineHeight(labelSize(), theme().terminal),
            color: props.selected ? groupFg().text : groupFg().secondary,
          }}
        >
          {props.label}
        </Text>
      </View>
    </Button>
  );
}
