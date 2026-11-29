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

import { Canvas, keymap, Scroll, Text, View, token } from 'nsh';
import { Slider } from 'nsh/base';
import { thinkingLevelLabel, tr } from '../../locale';
import { spacing, type } from '../../theme/tokens';
import { glassSurfaceStyle } from '../../ui';

export function ThinkingSlider(props: {
  stops: readonly (string | null)[];
  value: string | null;
  disabled: boolean;
  maxHeight: number;
  onChange: (level: string | null) => void;
  onCommit: (level: string | null) => void;
  onClose: () => void;
}) {
  keymap.bind('escape', props.onClose, { when: 'always' });
  const inset = 22;
  const index = () => Math.max(0, props.stops.indexOf(props.value));
  const label = () => (props.value === null ? tr('Default') : thinkingLevelLabel(props.value));
  return (
    <Scroll
      testID="chat-thinking-slider"
      keyboardShouldPersistTaps="always"
      style={{ ...glassSurfaceStyle(22), width: '100%', maxWidth: 680, maxHeight: props.maxHeight }}
    >
      <View style={{ paddingHorizontal: 8, paddingVertical: 4 }}>
        <Text
          accessibilityElementsHidden
          style={{
            ...type.subheadlineMedium,
            color: token('glass-foreground'),
            textAlign: 'center',
          }}
        >
          {label()}
        </Text>
        <View>
          <Slider
            min={0}
            max={props.stops.length - 1}
            step={1}
            value={index()}
            accessibilityLabel={tr('Thinking level') + ' · ' + label()}
            disabled={props.disabled}
            trackStyle={{
              height: spacing.rowMinHeight,
              paddingHorizontal: inset,
              justifyContent: 'center',
            }}
            indicatorStyle={{
              height: 24,
              borderRadius: 12,
              backgroundColor: token('glass-slider-track'),
            }}
            rangeStyle={{ borderRadius: 12, backgroundColor: token('glass-accent') }}
            thumbClass="focus-visible:ring-2"
            thumbStyle={{
              ...glassSurfaceStyle(14),
              width: 28,
              height: 28,
              backgroundColor: token('glass-slider-thumb'),
              borderColor: token('glass-slider-thumb-edge'),
            }}
            onChange={({ value }) => {
              if (typeof value === 'number') props.onChange(props.stops[value]!);
            }}
            onChangeEnd={({ value }) => {
              if (typeof value === 'number') props.onCommit(props.stops[value]!);
            }}
          />
          <Canvas
            accessibilityElementsHidden
            class="rtl:-scale-x-100"
            style={{
              position: 'absolute',
              top: 0,
              right: 0,
              bottom: 0,
              left: 0,
              pointerEvents: 'none',
            }}
            draw={(cx, { width, height }) => {
              const active = index();
              const last = props.stops.length - 1;
              for (let i = 0; i <= last; i++) {
                if (i === active) continue;
                cx.fillStyle = token(i < active ? 'surface' : 'glass-muted');
                cx.beginPath();
                cx.arc(inset + ((width - 2 * inset) * i) / last, height / 2, 3, 0, Math.PI * 2);
                cx.fill();
              }
            }}
          />
        </View>
      </View>
    </Scroll>
  );
}
