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

import { Canvas, signal, Text, View } from 'nsh';
import { Popover } from 'nsh/base';
import type { ComposerContextUsage } from '../../../../packages/plugin-sdk/src/composer-view.js';
import { composerToolbar } from './composerToolbar';
import { tr } from './locale';
import {
  Button,
  FONT_SIZES,
  Tooltip,
  dropdownMotionConfig,
  lookRadius,
  resolveFloatingSurfaceStyle,
  resolveReadableToneForeground,
  useResolvedTheme,
} from '@maka-agent/ui';
import { formatCompactCount, formatDecimal } from './numberFormat';
import { TokenCount } from './TokenCount';

// A ring for how much of the model's context the conversation uses; the
// numbers are in its tooltip and popover. Visibility follows Settings › General › Composer.
export function ContextGauge(props: { usage: () => ComposerContextUsage }) {
  const theme = () => useResolvedTheme();
  const open = signal(false);
  const prefix = () => (props.usage().approximate ? '≈' : '');
  const percent = () => {
    const share = props.usage().tokens / props.usage().window;
    return share > 0 && share < 0.005 ? '<1%' : `${Math.round(share * 100)}%`;
  };
  const speed = () => {
    const speed = props.usage().outputTokensPerSecond;
    return speed === null ? '' : tr('{speed} tok/s', { speed: formatDecimal(speed, 1, 1) });
  };
  const summary = () =>
    [
      `${tr('Context')} ${prefix()}${formatCompactCount(props.usage().tokens)} / ${formatCompactCount(props.usage().window)}`,
      percent(),
      speed(),
    ]
      .filter(Boolean)
      .join(' · ');
  const share = () => Math.min(1, props.usage().tokens / props.usage().window);
  const visible = () => {
    const mode = composerToolbar.contextUsage();
    return mode === 'always' || (mode === 'high' && share() >= 0.7);
  };
  const color = () => {
    const t = theme();
    return share() >= 0.9 ? t.colors.danger : share() >= 0.7 ? t.colors.warning : t.colors.muted;
  };
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const floatingMuted = () => {
    const t = theme();
    return resolveReadableToneForeground(
      t.surfaces.floating.foregrounds.muted,
      t.surfaces.floating.background,
      t,
    );
  };
  return (
    <If when={visible()}>
      <Popover
        open={open()}
        onOpenChange={({ open: next }) => open.set(next)}
        closeOnEscape
        closeOnPressOutside
        placement="top"
        align="end"
        offset={8}
        {...dropdownMotionConfig(theme(), 'top', 'end')}
        popupStyle={{ ...resolveFloatingSurfaceStyle(theme()), padding: 12 }}
        trigger={
          <Button
            emphasis="quiet"
            size="sm"
            surface="sheet"
            accessibilityLabel={summary()}
            tooltip={<Tooltip content={open() ? undefined : summary()} />}
            style={{
              width: 24,
              height: 28,
              minHeight: 28,
              paddingHorizontal: 0,
              paddingVertical: 0,
              alignItems: 'center',
              justifyContent: 'center',
              flexShrink: 0,
              borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 6),
              cursor: 'pointer',
            }}
          >
            <Canvas
              accessibilityElementsHidden
              style={[{ width: 14, height: 14 }, { pointerEvents: 'none' }]}
              draw={(cx) => {
                const t = theme();
                cx.lineWidth = 1.5;
                cx.lineCap = 'round';
                cx.strokeStyle = t.colors.pressed;
                cx.beginPath();
                cx.arc(7, 7, 5.5, 0, Math.PI * 2);
                cx.stroke();
                // A small share still shows as a short arc.
                const start = -Math.PI / 2;
                cx.strokeStyle = color();
                cx.beginPath();
                cx.arc(7, 7, 5.5, start, start + Math.max(0.04, share()) * Math.PI * 2);
                cx.stroke();
              }}
            />
          </Button>
        }
      >
        <View style={{ flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 5 }}>
          <Text style={{ ...captionStyle(), color: floatingMuted() }}>{tr('Context')}</Text>
          <TokenCount
            label={tr('Context used (tokens)')}
            prefix={prefix()}
            value={props.usage().tokens}
            style={captionStyle()}
          />
          <Text style={{ ...captionStyle(), color: floatingMuted() }}>/</Text>
          <TokenCount
            label={tr('Context window (tokens)')}
            value={props.usage().window}
            style={captionStyle()}
          />
          <Text
            style={{
              ...captionStyle(),
              color: floatingMuted(),
              fontVariant: ['tabular-nums'],
            }}
          >
            {[percent(), speed()].filter(Boolean).join(' · ')}
          </Text>
        </View>
      </Popover>
    </If>
  );
}
