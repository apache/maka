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

import { MOTION_TW } from '@maka-agent/ui/tokens';
import { Text, View, token } from 'nsh';
import { Input, Presence } from 'nsh/base';
import { tr } from '../locale';
import { motion, spacing, type } from '../theme/tokens';
import { Button } from './Button';
import { Icon } from './Icon';

export function SearchField(props: {
  value: string;
  placeholder: string;
  onChange: (value: string) => void;
  accessibilityLabel?: string;
}) {
  return (
    <View
      style={{
        marginHorizontal: spacing.pageX,
        marginBottom: 12,
        minHeight: 38,
        paddingHorizontal: 10,
        borderRadius: 10,
        borderCurve: 'continuous',
        backgroundColor: token('surface-muted'),
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
      }}
    >
      <Icon name="search" color={token('muted-foreground')} size={16} />
      <Input
        accessibilityLabel={props.accessibilityLabel ?? props.placeholder}
        value={props.value}
        placeholder={props.placeholder}
        onChange={({ value }) => props.onChange(value)}
        style={{
          flex: 1,
          ...type.body,
          color: token('foreground'),
          placeholderColor: token('muted-foreground'),
          paddingVertical: 6,
          backgroundColor: 'transparent',
        }}
      />
      <Presence
        when={props.value.length > 0}
        class={`transition-[opacity,transform] duration-${motion.indicatorIn} ${MOTION_TW.ease} ${MOTION_TW.reduce}`}
        startingClass="opacity-0 scale-[0.75]"
        endingClass={`opacity-0 scale-[0.75] duration-${motion.indicatorOut}`}
        style={{ pointerEvents: props.value.length > 0 ? 'auto' : 'none' }}
      >
        <Button
          accessibilityLabel={tr('Clear search')}
          disabled={props.value.length === 0}
          onPress={() => {
            if (props.value.length > 0) props.onChange('');
          }}
          hitSlop={8}
          style={{
            width: 28,
            height: 28,
            borderRadius: 14,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="close" color={token('muted-foreground')} size={15} />
        </Button>
      </Presence>
    </View>
  );
}
