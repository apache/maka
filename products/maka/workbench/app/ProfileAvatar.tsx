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

import { Text, View } from 'nsh';
import type { ProfileAvatar as Avatar } from '../../../../packages/plugin-sdk/src/index.js';
import { Icon } from './Icon';
import { FONT_WEIGHTS, useResolvedTheme } from '@maka-agent/ui';

type AvatarColors = { background: string; foreground: string };

// Light: a pale tinted fill with deep ink; dark: a muted deep fill with the pale tint as ink.
// Each pair reads at >= 7:1.
const palette = {
  light: {
    blue: { background: '#d5ebfe', foreground: '#114b75' },
    green: { background: '#d5f0e0', foreground: '#015636' },
    rose: { background: '#fbdfeb', foreground: '#6b314e' },
    amber: { background: '#f8e4cf', foreground: '#663d00' },
  },
  dark: {
    blue: { background: '#234058', foreground: '#d5ebfe' },
    green: { background: '#204633', foreground: '#d5f0e0' },
    rose: { background: '#533141', foreground: '#fbdfeb' },
    amber: { background: '#50381b', foreground: '#f8e4cf' },
  },
} satisfies Record<'light' | 'dark', Record<Avatar, AvatarColors>>;

export function ProfileAvatar(props: { name: string; avatar?: Avatar | null; size: number }) {
  const theme = () => useResolvedTheme();
  const color = () =>
    props.avatar ? palette[theme().dark ? 'dark' : 'light'][props.avatar] : null;
  const foreground = () => color()?.foreground ?? theme().surfaces.panel.foregrounds.secondary;
  const initial = () => Array.from(props.name.trim())[0]?.toLocaleUpperCase();
  return (
    <View
      accessibilityElementsHidden
      style={{
        width: props.size,
        height: props.size,
        borderRadius: props.size / 2,
        flexShrink: 0,
        alignItems: 'center',
        justifyContent: 'center',
        backgroundColor: color()?.background ?? theme().surfaces.group.background,
      }}
    >
      <If
        when={initial()}
        else={<Icon name="user" size={Math.round(props.size * 0.56)} color={foreground()} />}
      >
        <Text
          style={{
            fontSize: props.size * 0.46,
            fontWeight: FONT_WEIGHTS.semibold,
            color: foreground(),
          }}
        >
          {initial()}
        </Text>
      </If>
    </View>
  );
}
