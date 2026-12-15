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
import { spacing, type } from '../../theme/tokens';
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
  selected: boolean;
  disabled: boolean;
  onPress: () => void;
}) {
  return (
    <Button
      style={target}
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
          backgroundColor: props.selected ? token('primary') : 'transparent',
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
  const { count, busy, clear, cancel, share } = props.selection;
  const stacked = () => windowSize().width / fontScale() < 390;
  return (
    <View
      style={{
        ...glassSurfaceStyle(stacked() ? spacing.panelRadius : spacing.pillRadius),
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
          {tr('{count} selected', { count: count() })}
        </Text>
      </If>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          paddingHorizontal: 6,
          paddingVertical: 4,
        }}
      >
        <Button accessibilityLabel={tr('Cancel')} style={target} onPress={cancel} disabled={busy()}>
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
            {tr('{count} selected', { count: count() })}
          </Text>
        </If>
        <Button
          accessibilityLabel={tr('Clear')}
          onPress={clear}
          disabled={busy() || !count()}
          style={{
            minHeight: 44,
            minWidth: 44,
            justifyContent: 'center',
            alignItems: 'center',
            paddingHorizontal: 6,
          }}
        >
          <Text style={{ ...type.subheadlineMedium, color: token('glass-accent') }}>
            {tr('Clear')}
          </Text>
        </Button>
        <Button
          accessibilityLabel={tr('Share or export selection…')}
          style={target}
          onPress={() => void share()}
          disabled={busy() || !count()}
        >
          <Icon name="share" color={token('glass-accent')} size={21} />
        </Button>
      </View>
    </View>
  );
}
