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

import { signal, Text, View, type JSX } from 'nsh';
import { tr } from '../locale';
import {
  Button,
  FONT_SIZES,
  resolveSurfaceStatusForeground,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';

export function SpecProblem(props: {
  title?: string;
  reason: string;
  actions?: JSX.Element;
  source?(): JSX.Element;
}) {
  const theme = () => useResolvedTheme();
  const expanded = signal(false);
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  return (
    <View
      style={{
        backgroundColor: theme().surfaces.group.background,
        borderRadius: resolveThemeNominalRadius(theme(), 12),
        width: '100%',
        minWidth: 0,
        padding: 12,
        gap: 8,
      }}
    >
      <Text style={{ ...captionStyle(), color: theme().surfaces.group.foregrounds.text }}>
        {props.title ?? tr('Could not display this interface.')}
      </Text>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 4 }}>
        {props.actions}
        <Button
          size="sm"
          surface="group"
          emphasis="quiet"
          label={expanded() ? tr('Hide error details') : tr('Show error details')}
          onPress={() => expanded.set(!expanded())}
        />
      </View>
      <If when={expanded()}>
        <Text
          style={{
            ...captionStyle(),
            color: resolveSurfaceStatusForeground(theme(), 'group', 'danger'),
            userSelect: 'text',
          }}
        >
          {props.reason}
        </Text>
        {props.source?.()}
      </If>
    </View>
  );
}
