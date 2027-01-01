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

import { Image, View } from 'nsh';
import type { QuickEntry } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { Icon, isIconName } from './Icon';
import { MakaMark } from './QuickBar';
import { useResolvedTheme } from '@maka-agent/ui';

type Mark = Parameters<typeof Icon>[0]['name'] | 'maka';

const isMark = (value: string): value is Mark => value === 'maka' || isIconName(value);

export function PluginIcon(props: {
  icon?: string | null;
  entry?: QuickEntry | undefined;
  muted: boolean;
}) {
  const theme = () => useResolvedTheme();
  const name = (): Mark =>
    props.entry?.icon ?? (props.icon && isMark(props.icon) ? props.icon : undefined) ?? 'app';
  const image = () => props.entry?.image?.();
  return (
    <View
      accessibilityElementsHidden
      style={[
        {
          width: 20,
          height: 20,
          flexShrink: 0,
          alignItems: 'center',
          justifyContent: 'center',
          opacity: props.muted ? 0.5 : 1,
        },
        { pointerEvents: 'none' },
      ]}
    >
      <If
        when={!!image()}
        else={
          <If
            when={name() === 'maka'}
            else={
              <Icon
                name={name() as Exclude<Mark, 'maka'>}
                size={16}
                color={theme().surfaces.panel.foregrounds.secondary}
              />
            }
          >
            <MakaMark />
          </If>
        }
      >
        <Image src={image()!} style={{ width: 18, height: 18, objectFit: 'contain' }} />
      </If>
    </View>
  );
}
