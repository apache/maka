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

import { View } from 'nsh';
import { Input, type RichNodeViewProps } from 'nsh/base';
import { Icon } from '../../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../../products/maka/workbench/app/locale';
import {
  Button,
  FONT_SIZES,
  Tooltip,
  lookRadius,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';

const TONES = ['info', 'warning', 'success'] as const;

export interface CalloutBlockCallbacks {
  quoteCallout?: (payload: { tone: string; text: string }) => void;
}

export function createCalloutBlockView(callbacks?: CalloutBlockCallbacks) {
  return function CalloutBlockViewInner(props: RichNodeViewProps) {
    const theme = () => useResolvedTheme();
    const r = (n: number) => (theme().terminal ? 0 : lookRadius(theme().look, n));
    const tone = () => {
      const raw = props.node.attrs.tone;
      return raw === 'warning' || raw === 'success' ? raw : 'info';
    };
    const text = () => (typeof props.node.attrs.text === 'string' ? props.node.attrs.text : '');

    const cycleTone = () => {
      const next = TONES[(TONES.indexOf(tone()) + 1) % TONES.length];
      props.updateAttributes({ tone: next });
    };

    const accentColor = () => {
      switch (tone()) {
        case 'warning':
          return resolveSurfaceStatusForeground(theme(), 'group', 'warning');
        case 'success':
          return resolveSurfaceStatusForeground(theme(), 'group', 'success');
        default:
          return theme().surfaces.group.foregrounds.accentText;
      }
    };

    const iconName = () => {
      switch (tone()) {
        case 'warning':
          return 'warning' as const;
        case 'success':
          return 'check' as const;
        default:
          return 'info' as const;
      }
    };

    return (
      <View
        style={{
          marginVertical: 6,
          paddingHorizontal: 12,
          paddingVertical: 10,
          borderRadius: r(10),
          borderWidth: theme().geometry.lineWidth,
          borderColor: props.selected ? theme().colors.accent : theme().colors.lineSoft,
          borderLeftWidth: 3,
          borderLeftColor: accentColor(),
          backgroundColor: theme().surfaces.group.background,
          flexDirection: 'row',
          alignItems: 'flex-start',
          gap: 8,
        }}
      >
        <Button
          emphasis="quiet"
          surface="group"
          size="sm"
          accessibilityLabel={tr('Change callout tone')}
          onPress={cycleTone}
          style={{
            minHeight: 0,
            paddingHorizontal: 0,
            paddingVertical: 0,
            width: 24,
            height: 24,
            borderRadius: r(6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name={iconName()} size={15} color={accentColor()} />
        </Button>
        <Input
          multiline
          value={text()}
          onChange={({ value }) => props.updateAttributes({ text: value })}
          placeholder={tr('Callout…')}
          style={{
            fontSize: FONT_SIZES.body,
            lineHeight: theme().terminal ? 16 : 24,
            flex: 1,
            minWidth: 0,
            color: theme().surfaces.group.foregrounds.text,
          }}
        />
        <If when={Boolean(callbacks?.quoteCallout) && text().trim().length > 0}>
          <Button
            emphasis="quiet"
            surface="group"
            size="sm"
            accessibilityLabel={tr('Quote to Session')}
            tooltip={<Tooltip content={tr('Quote')} />}
            onPress={() => callbacks?.quoteCallout?.({ tone: tone(), text: text().trim() })}
            style={{
              minHeight: 0,
              paddingHorizontal: 0,
              paddingVertical: 0,
              width: 24,
              height: 24,
              borderRadius: r(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="ask" size={13} color={theme().surfaces.group.foregrounds.accentText} />
          </Button>
        </If>
        <Button
          emphasis="quiet"
          surface="group"
          size="sm"
          accessibilityLabel={tr('Remove callout')}
          onPress={() => props.deleteNode()}
          style={{
            minHeight: 0,
            paddingHorizontal: 0,
            paddingVertical: 0,
            width: 24,
            height: 24,
            borderRadius: r(6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="trash" size={13} color={theme().surfaces.group.foregrounds.muted} />
        </Button>
      </View>
    );
  };
}

export const CalloutBlockView = createCalloutBlockView();
