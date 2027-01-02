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

import { nativeComponent, platform, reduceMotion, token, View } from 'nsh';
import { motion } from '../theme/tokens';
import { Icon } from './Icon';

const SymbolView = nativeComponent<{
  symbol: 'copy' | 'copied' | 'collapsed' | 'expanded';
  tint: string;
}>('MakaSymbol', { props: ['symbol', 'tint'] });

export function CopySymbol(props: { copied: boolean }) {
  if (platform.os !== 'ios')
    return (
      <View
        accessibilityElementsHidden
        style={{
          width: 20,
          height: 20,
          position: 'relative',
          alignItems: 'center',
          justifyContent: 'center',
        }}
      >
        <View
          class={`transition-[opacity,transform] duration-${motion.swapIcon} ease-in-out motion-reduce:transition-none`}
          style={{
            position: 'absolute',
            top: 0,
            right: 0,
            bottom: 0,
            left: 0,
            alignItems: 'center',
            justifyContent: 'center',
            opacity: props.copied ? 0 : 1,
            scale: props.copied && !reduceMotion() ? 0.25 : 1,
          }}
        >
          <Icon name="copy" color={token('glass-foreground')} />
        </View>
        <View
          class={`transition-[opacity,transform] duration-${motion.swapIcon} ease-in-out motion-reduce:transition-none`}
          style={{
            position: 'absolute',
            top: 0,
            right: 0,
            bottom: 0,
            left: 0,
            alignItems: 'center',
            justifyContent: 'center',
            opacity: props.copied ? 1 : 0,
            scale: props.copied || reduceMotion() ? 1 : 0.25,
          }}
        >
          <Icon name="check" color={token('glass-foreground')} />
        </View>
      </View>
    );
  return (
    <SymbolView
      accessibilityElementsHidden
      symbol={props.copied ? 'copied' : 'copy'}
      tint={token('glass-foreground')}
      style={{ width: 20, height: 20, pointerEvents: 'none' }}
    />
  );
}

export function DisclosureSymbol(props: { expanded: boolean }) {
  if (platform.os !== 'ios')
    return (
      <Icon
        name={props.expanded ? 'chevronDown' : 'chevronRight'}
        size={13}
        color={token('tertiary-foreground')}
      />
    );
  return (
    <SymbolView
      accessibilityElementsHidden
      symbol={props.expanded ? 'expanded' : 'collapsed'}
      tint={token('tertiary-foreground')}
      style={{ width: 13, height: 13, flexShrink: 0, pointerEvents: 'none' }}
    />
  );
}
