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

import { Canvas, Text, View } from 'nsh';
import { computePairingCodeLayout } from './remoteAccessCore';
import { SettingsButton } from './SettingsPage';
import { FONT_SIZES, FONT_WEIGHTS, lookRadius, useResolvedTheme } from '@maka-agent/ui';

export function PairingCode(props: {
  grid: Uint8Array[] | null | undefined;
  size?: number;
  centered?: boolean;
  loading?: boolean;
  expired?: boolean;
  expiredLabel?: string;
  regenerateLabel?: string;
  onRegenerate?: () => void;
}) {
  const code = () => props.grid;
  const minSize = () => props.size ?? 176;
  const layout = () => {
    const grid = code();
    return grid && grid.length > 0 ? computePairingCodeLayout(grid.length, minSize()) : null;
  };
  const theme = () => useResolvedTheme();
  const boxSize = () => layout()?.canvasSize ?? minSize();
  const shown = () => Boolean(code() || props.loading);

  return (
    <If when={shown()}>
      <View
        style={{
          width: boxSize(),
          height: boxSize(),
          flexShrink: 0,
          alignSelf: props.centered === false ? 'flex-start' : 'center',
          borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 12),
          borderWidth: theme().geometry.lineWidth,
          borderColor: theme().colors.lineSoft,
          backgroundColor: code() && !props.expired ? '#ffffff' : theme().surfaces.group.background,
          overflow: 'hidden',
          alignItems: 'center',
          justifyContent: 'center',
        }}
      >
        <If when={code()}>
          <View
            style={{
              width: boxSize(),
              height: boxSize(),
              opacity: props.expired ? 0.14 : 1,
            }}
          >
            <Canvas
              accessibilityElementsHidden
              style={{
                width: boxSize(),
                height: boxSize(),
              }}
              draw={(ctx) => {
                const grid = code();
                const geom = layout();
                if (!grid || !grid.length || !geom) return;
                const { canvasSize, moduleSize, offset } = geom;
                ctx.fillStyle = '#ffffff';
                ctx.fillRect(0, 0, canvasSize, canvasSize);
                ctx.fillStyle = '#111111';
                for (let y = 0; y < grid.length; y++) {
                  for (let x = 0; x < grid.length; x++) {
                    if (grid[y]![x]) {
                      ctx.fillRect(
                        offset + x * moduleSize,
                        offset + y * moduleSize,
                        moduleSize,
                        moduleSize,
                      );
                    }
                  }
                }
              }}
            />
          </View>
        </If>
        <If when={props.expired}>
          <View
            style={{
              position: 'absolute',
              top: 0,
              left: 0,
              right: 0,
              bottom: 0,
              flexDirection: 'column',
              alignItems: 'center',
              justifyContent: 'center',
              gap: 8,
              padding: 12,
            }}
          >
            <If when={props.expiredLabel}>
              <Text
                style={{
                  fontSize: FONT_SIZES.secondary,
                  lineHeight: theme().terminal ? 16 : 20,
                  fontWeight: FONT_WEIGHTS.medium,
                  color: theme().surfaces.group.foregrounds.text,
                  textAlign: 'center',
                }}
              >
                {props.expiredLabel}
              </Text>
            </If>
            <If when={props.onRegenerate && props.regenerateLabel}>
              <SettingsButton label={props.regenerateLabel!} onPress={props.onRegenerate!} />
            </If>
          </View>
        </If>
      </View>
    </If>
  );
}
