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
  bodyTextStyle,
  C,
  lineWidth,
  radius,
  textTooltip,
} from '../../../../../products/maka/workbench/app/ui';

const TONES = ['info', 'warning', 'success'] as const;

export interface CalloutBlockCallbacks {
  quoteCallout?: (payload: { tone: string; text: string }) => void;
}

export function createCalloutBlockView(callbacks?: CalloutBlockCallbacks) {
  return function CalloutBlockViewInner(props: RichNodeViewProps) {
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
          return C.warning;
        case 'success':
          return C.success;
        default:
          return C.accentText;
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
          borderRadius: radius(10),
          borderWidth: lineWidth(),
          borderColor: props.selected ? C.accent : C.lineSoft,
          borderLeftWidth: 3,
          borderLeftColor: accentColor(),
          backgroundColor: C.card,
          flexDirection: 'row',
          alignItems: 'flex-start',
          gap: 8,
        }}
      >
        <Button
          accessibilityLabel={tr('Change callout tone')}
          onPress={cycleTone}
          style={{
            width: 24,
            height: 24,
            borderRadius: radius(6),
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
            ...bodyTextStyle,
            flex: 1,
            minWidth: 0,
            color: C.text,
          }}
        />
        <If when={Boolean(callbacks?.quoteCallout) && text().trim().length > 0}>
          <Button
            accessibilityLabel={tr('Quote to Session')}
            tooltip={textTooltip(() => tr('Quote'))}
            onPress={() => callbacks?.quoteCallout?.({ tone: tone(), text: text().trim() })}
            style={{
              width: 24,
              height: 24,
              borderRadius: radius(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="ask" size={13} color={C.accentText} />
          </Button>
        </If>
        <Button
          accessibilityLabel={tr('Remove callout')}
          onPress={() => props.deleteNode()}
          style={{
            width: 24,
            height: 24,
            borderRadius: radius(6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="trash" size={13} color={C.muted} />
        </Button>
      </View>
    );
  };
}

export const CalloutBlockView = createCalloutBlockView();
