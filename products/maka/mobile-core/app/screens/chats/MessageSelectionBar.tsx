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

import { fontScale, Text, token, View, windowSize } from 'nsh';
import { tr } from '../../locale';
import { largePhoneText, spacing, type } from '../../theme/tokens';
import { Button, glassSurfaceStyle, Icon } from '../../ui';
import type { createMessageSelection } from './messageSelection';

type Selection = ReturnType<typeof createMessageSelection>;

const target = {
  width: 44,
  height: 44,
  alignItems: 'center',
  justifyContent: 'center',
} as const;

export function MessageCheckbox(props: {
  sender: string;
  position: number;
  overlay: boolean;
  selected: boolean;
  disabled: boolean;
  onPress: () => void;
}) {
  return (
    <Button
      style={props.overlay ? { ...target, position: 'absolute', left: 0 } : target}
      accessibilityLabel={
        (props.selected ? tr('Deselect message') : tr('Select message')) +
        ': ' +
        props.sender +
        ' ' +
        props.position
      }
      accessibilityState={{ selected: props.selected }}
      disabled={props.disabled}
      onPress={props.onPress}
    >
      <View
        style={{
          width: 24,
          height: 24,
          borderRadius: 12,
          borderWidth: 2,
          borderColor: token(props.selected ? 'primary' : 'muted-foreground'),
          backgroundColor: props.selected
            ? token('primary')
            : props.overlay
              ? token('surface')
              : 'transparent',
          alignItems: 'center',
          justifyContent: 'center',
        }}
      >
        <If when={props.selected}>
          <Icon name="check" color={token('primary-foreground')} size={18} strokeWidth={2.5} />
        </If>
      </View>
    </Button>
  );
}

export function MessageSelectionBar(props: { selection: Selection }) {
  const { count, busy, clear, cancel, quote, quoting, canQuote, canExport, copy, share } =
    props.selection;
  const stacked = () => windowSize().width / fontScale() < 440;
  const label = () => (quoting() ? tr('Loading…') : tr('{count} selected', { count: count() }));
  return (
    <View
      style={{
        ...glassSurfaceStyle(stacked() ? spacing.panelRadius : spacing.pillRadius),
        paddingHorizontal: 6,
        paddingVertical: 4,
      }}
    >
      <If when={stacked()}>
        <Text
          style={{
            ...type.body,
            color: token('glass-foreground'),
            textAlign: 'center',
            paddingHorizontal: 12,
          }}
        >
          {label()}
        </Text>
      </If>
      <View style={{ flexDirection: 'row', alignItems: 'center' }}>
        <Button
          ios={{ largeContentSymbol: 'xmark' }}
          accessibilityLabel={tr('Cancel')}
          style={target}
          onPress={cancel}
          disabled={busy() && !quoting()}
        >
          <Icon name="close" color={token('glass-foreground')} size={20} />
        </Button>
        <If when={!stacked()} else={<View style={{ flex: 1 }} />}>
          <Text
            style={{
              ...type.body,
              color: token('glass-foreground'),
              flex: 1,
              minWidth: 0,
              textAlign: 'center',
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {label()}
          </Text>
        </If>
        <Button
          ios={{ largeContentSymbol: largePhoneText() ? 'xmark.circle' : undefined }}
          accessibilityLabel={tr('Clear')}
          onPress={clear}
          disabled={busy() || !count()}
          style={{
            flexShrink: 1,
            minHeight: 44,
            minWidth: 44,
            justifyContent: 'center',
            alignItems: 'center',
            paddingHorizontal: 6,
          }}
        >
          <If
            when={largePhoneText()}
            else={
              <Text
                style={{
                  ...type.subheadlineMedium,
                  color: token('glass-accent'),
                  numberOfLines: 1,
                  textOverflow: 'ellipsis',
                }}
              >
                {tr('Clear')}
              </Text>
            }
          >
            <Icon name="xCircle" color={token('glass-accent')} size={21} />
          </If>
        </Button>
        <Button
          ios={{ largeContentSymbol: 'quote.bubble' }}
          accessibilityLabel={tr('Quote')}
          style={target}
          disabled={!canQuote()}
          onPress={() => void quote()}
        >
          <Icon name="quote" color={token('glass-accent')} size={21} />
        </Button>
        <Button
          ios={{ largeContentSymbol: 'doc.on.doc' }}
          accessibilityLabel={tr('Copy')}
          style={target}
          disabled={!canExport()}
          onPress={() => void copy()}
        >
          <Icon name="copy" color={token('glass-accent')} size={21} />
        </Button>
        <Button
          ios={{ largeContentSymbol: 'square.and.arrow.up' }}
          accessibilityLabel={tr('Share or export selection…')}
          style={target}
          onPress={() => void share()}
          disabled={!canExport()}
        >
          <Icon name="share" color={token('glass-accent')} size={21} />
        </Button>
      </View>
    </View>
  );
}
