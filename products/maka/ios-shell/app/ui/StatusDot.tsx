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

const glyph = { online: 'check', working: 'play', waiting: 'clock', error: 'warning' } as const;

export type StatusKind = 'online' | 'working' | 'waiting' | 'offline' | 'error';

export function StatusDot(props: { kind: StatusKind; size?: number }) {
  const size = () => props.size ?? 8;
  const symbols = () => increaseContrast() || differentiateWithoutColor();
  const color = () => {
    if (symbols()) return token('foreground');
    switch (props.kind) {
      case 'online':
        return token('success');
      case 'working':
        return token('primary');
      case 'waiting':
        return token('warning');
      case 'error':
        return token('destructive');
      case 'offline':
        return token('offline');
    }
  };
  const hollow = () => props.kind === 'offline';
  const radius = () =>
    props.kind === 'error' ? Math.max(1.5, Math.round(size() * 0.25)) : size() / 2;
  return (
    <If
      when={symbols() && props.kind !== 'offline' ? glyph[props.kind] : undefined}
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
      {(name) => <Icon name={name()} size={14} color={color()} strokeWidth={2.5} />}
    </If>
  );
}
