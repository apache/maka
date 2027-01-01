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
import {
  resolveReadableToneForeground,
  resolveSecondaryTextStyle,
  useResolvedTheme,
} from '@maka-agent/ui';
import type { RolePermissions } from '../../../../packages/plugin-sdk/src/index.js';
import { Icon } from './Icon';
import { tr } from './locale';

export function roomRoleAccess(permissions: RolePermissions) {
  switch (permissions) {
    case 'read_only':
      return tr('Read-only');
    case 'workspace_write':
      return tr('Workspace write');
    case 'inherit':
      return tr('Full access');
  }
}

export function RoomHomeLabel(props: { title(): string | null | undefined }) {
  const theme = () => useResolvedTheme();
  const color = () =>
    resolveReadableToneForeground(
      theme().colors.secondary,
      theme().surfaces.panel.background,
      theme(),
    );
  return (
    <If when={props.title()}>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4, maxWidth: '45%' }}>
        <Icon name="rooms" size={12} color={color()} />
        <Text
          style={{
            ...resolveSecondaryTextStyle(theme()),
            color: color(),
            flexShrink: 1,
            numberOfLines: 1,
          }}
        >
          {props.title()}
        </Text>
      </View>
    </If>
  );
}
