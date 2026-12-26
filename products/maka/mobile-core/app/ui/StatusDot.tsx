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

import { View, token } from 'nsh';
import { differentiateWithoutColor, increaseContrast } from '../theme/tokens';
import { Icon } from './Icon';

import { status, type StatusKind } from './status';

export type { StatusKind } from './status';

export function StatusDot(props: { kind: StatusKind; size?: number }) {
  const size = () => props.size ?? 8;
  const symbols = () => increaseContrast() || differentiateWithoutColor();
  const color = () => token(status[props.kind].color);
  const hollow = () => props.kind === 'offline';
  const radius = () =>
    props.kind === 'error' ? Math.max(1.5, Math.round(size() * 0.25)) : size() / 2;
  return (
    <If
      when={symbols() ? status[props.kind].glyph : undefined}
      else={
        <View
          accessibilityElementsHidden
          style={{
            width: size(),
            height: size(),
            borderRadius: radius(),
            backgroundColor: hollow() ? 'transparent' : color(),
            borderWidth: hollow() ? 1.5 : 0,
            borderColor: hollow() ? color() : undefined,
          }}
        />
      }
    >
      {(name) => <Icon name={name()} size={size()} color={color()} strokeWidth={2.5} />}
    </If>
  );
}
