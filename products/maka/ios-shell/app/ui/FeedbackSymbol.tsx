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

import { nativeComponent, platform, token } from 'nsh';
import { Icon } from './Icon';

const SymbolView = nativeComponent<{
  symbol: 'copy' | 'copied' | 'collapsed' | 'expanded';
  tint: string;
}>('MakaSymbol', { props: ['symbol', 'tint'] });

export function CopySymbol(props: { copied: boolean }) {
  if (platform.os !== 'ios')
    return <Icon name={props.copied ? 'check' : 'copy'} color={token('glass-foreground')} />;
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
      style={{ width: 13, height: 13, pointerEvents: 'none' }}
    />
  );
}
