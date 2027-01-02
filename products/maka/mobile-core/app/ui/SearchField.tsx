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

import { type InputRef, platform, signal, Text, View, token } from 'nsh';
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
  const ios = platform.os === 'ios';
  let field: InputRef | undefined;
  const focused = signal(false);
  const clear = () => {
    if (ios) field?.commitComposition();
    props.onChange('');
  };
  const search = () => (
    <View
      style={{
        ...(ios ? { flex: 1, minWidth: 0 } : { marginHorizontal: spacing.pageX, marginBottom: 12 }),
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
        ref={(ref) => (field = ref)}
        onFocus={ios ? () => focused.set(true) : undefined}
        onBlur={ios ? () => focused.set(false) : undefined}
        autoCapitalize={ios ? 'none' : undefined}
        autoCorrect={ios ? false : undefined}
        returnKeyType={ios ? 'search' : undefined}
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
        class={`transition-[opacity,transform] duration-${motion.indicatorIn} ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none`}
        startingClass="opacity-0 scale-[0.75]"
        endingClass={`opacity-0 scale-[0.75] duration-${motion.indicatorOut}`}
        style={{ pointerEvents: props.value.length > 0 ? 'auto' : 'none' }}
      >
        <Button
          accessibilityLabel={tr('Clear search')}
          disabled={props.value.length === 0}
          onPress={() => {
            if (props.value.length > 0) clear();
            if (ios) field?.focus();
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
          <If when={ios} else={<Icon name="close" color={token('muted-foreground')} size={15} />}>
            <View
              style={{
                width: 18,
                height: 18,
                borderRadius: 9,
                backgroundColor: token('muted-foreground'),
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon name="close" color={token('surface-muted')} size={12} />
            </View>
          </If>
        </Button>
      </Presence>
    </View>
  );
  if (!ios) return search();
  return (
    <View
      style={{
        marginHorizontal: spacing.pageX,
        marginBottom: 9,
        minHeight: spacing.rowMinHeight,
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
      }}
    >
      {search()}
      <If when={focused()}>
        <Button
          accessibilityLabel={tr('Cancel')}
          activeStyle={{ opacity: 0.5 }}
          onPress={() => {
            clear();
            field?.blur();
          }}
          style={{ minHeight: spacing.rowMinHeight, justifyContent: 'center', maxWidth: '40%' }}
        >
          <Text
            style={{
              ...type.body,
              color: token('primary'),
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {tr('Cancel')}
          </Text>
        </Button>
      </If>
    </View>
  );
}
