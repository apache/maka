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

import { platform, Text } from 'nsh';
import {
  Button,
  FONT_SIZES,
  resolveButtonRecipe,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  useResolvedTheme,
} from '@maka-agent/ui';
import { useBakaNavigation } from './bakaNavigation';
import { tr } from './locale';
import { CARD_GAP } from './sideCardLayout';

export function CollapsedBakaNeedsYou() {
  const target = useBakaNavigation();
  if (!target) return null;
  const theme = () => useResolvedTheme();
  const height = () => (platform.idiom === 'phone' || platform.idiom === 'pad' ? 36 : 28);
  const warningColor = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const btn = resolveButtonRecipe(t, { emphasis: 'quiet', size: 'sm', surface: 'panel' });
    return resolveReadableToneAcross(
      t.colors.warning,
      [
        bg,
        resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
        resolveOpaqueLayer(btn.pressBackgroundColor, bg),
      ],
      t,
    );
  };
  return (
    <If when={target.needsYou()}>
      <Button
        emphasis="quiet"
        size="sm"
        surface="panel"
        accessibilityLabel={tr('Needs you')}
        onPress={target.showSidebar}
        style={{
          alignSelf: 'flex-start',
          height: height(),
          minHeight: height(),
          marginBottom: CARD_GAP,
          paddingHorizontal: 8,
          paddingVertical: 0,
          justifyContent: 'center',
        }}
      >
        <Text
          style={{
            fontSize: FONT_SIZES.secondary,
            lineHeight: theme().terminal ? 16 : 20,
            color: warningColor(),
          }}
        >
          {tr('Needs you')}
        </Text>
      </Button>
    </If>
  );
}
