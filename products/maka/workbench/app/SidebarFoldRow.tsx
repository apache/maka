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
import { sidebarRowHeight } from './chrome';
import { Icon } from './Icon';
import { CONTROL_RADIUS } from './sideCardLayout';
import { SIDEBAR_MARK_GAP, SIDEBAR_MARK_SLOT } from './SidebarStatusMark';
import {
  Button,
  FONT_SIZES,
  lookRadius,
  resolveFocusRingStyle,
  useResolvedTheme,
} from '@maka-agent/ui';

/** The one way a sidebar list folds: what is behind the row, then its chevron. The mark column says
 * what a row is, so it stays empty unless what is behind has a state to tell. */
export function SidebarFoldRow(props: {
  label: string;
  accessibilityLabel?: string;
  open: boolean;
  /** Omit when the row only loads more and nothing folds back. */
  foldable?: boolean;
  mark?: () => JSX.Element;
  toggle(): void;
}) {
  const theme = () => useResolvedTheme();
  const labelStyle = () => {
    const t = theme();
    return t.terminal
      ? { fontSize: FONT_SIZES.secondary, lineHeight: 16 }
      : {
          fontSize: FONT_SIZES.secondary,
          lineHeight: 18,
          transform: [{ translateY: -0.5 }],
        };
  };
  return (
    <Button
      emphasis="quiet"
      surface="canvas"
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      expanded={(props.foldable ?? true) ? props.open : undefined}
      onPress={props.toggle}
      style={{
        height: sidebarRowHeight(),
        flexDirection: 'row',
        alignItems: 'center',
        justifyContent: 'flex-start',
        gap: SIDEBAR_MARK_GAP,
        paddingHorizontal: 8,
        paddingVertical: 0,
        borderRadius: theme().terminal ? 0 : lookRadius(theme().look, CONTROL_RADIUS),
      }}
      focusStyle={resolveFocusRingStyle(theme())}
    >
      <View style={{ width: SIDEBAR_MARK_SLOT, alignItems: 'center' }}>{props.mark?.()}</View>
      <View style={{ flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 4 }}>
        <Text
          style={{
            ...labelStyle(),
            numberOfLines: 1,
            textOverflow: 'ellipsis',
            flexShrink: 1,
            minWidth: 0,
            color: props.mark
              ? theme().surfaces.canvas.foregrounds.text
              : theme().surfaces.canvas.foregrounds.muted,
          }}
        >
          {props.label}
        </Text>
        <Icon
          name={props.open ? 'up' : 'down'}
          size={12}
          color={theme().surfaces.canvas.foregrounds.muted}
        />
      </View>
    </Button>
  );
}

/** Beside a section's name, which folds the section. */
export function SidebarSectionChevron(props: { open: boolean }) {
  const theme = () => useResolvedTheme();
  return (
    <Icon
      name={props.open ? 'down' : 'right'}
      size={12}
      color={theme().surfaces.canvas.foregrounds.muted}
    />
  );
}
