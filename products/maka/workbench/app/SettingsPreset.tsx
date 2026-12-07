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
import { Button, C, captionTextStyle, radius, textTooltip } from './ui';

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
  return (
    <Button
      accessibilityLabel={props.label}
      tooltip={props.help ? textTooltip(() => props.help) : undefined}
      selected={props.selected}
      disabled={props.disabled}
      onPress={props.onPress}
      style={{ width: 120, padding: 4, borderRadius: radius(10), gap: 6, alignItems: 'center' }}
    >
      <View
        style={{
          width: 112,
          height: 72,
          borderRadius: radius(8),
          overflow: 'hidden',
          borderWidth: 2,
          borderColor: props.selected ? C.accent : C.line,
          pointerEvents: 'none',
        }}
      >
        {props.children}
      </View>
      <Text style={{ ...captionTextStyle, color: props.selected ? C.text : C.secondary }}>
        {props.label}
      </Text>
    </Button>
  );
}
