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

import { split, token } from 'nsh';
import { Button as BaseButton } from 'nsh/base';

type BaseButtonProps = Parameters<typeof BaseButton>[0];

export type ButtonProps = BaseButtonProps & {
  /** Opt out of the default touch press fill when a custom overlay handles it. */
  bare?: boolean;
};

/**
 * Touch button primitive over `nsh/base` `Button`.
 * Changes the control's fill on press via `activeStyle` (so inline `style.backgroundColor`
 * never masks press feedback, per DESIGN.md) and applies disabled opacity by default.
 */
export function Button(props: ButtonProps) {
  const [own, rest] = split(props, ['bare', 'class', 'activeStyle', 'children']);

  const hasExplicitClassActive = () =>
    typeof own.class === 'string' && own.class.includes('active:');
  const hasExplicitDisabled = () =>
    props.disabledStyle !== undefined ||
    (typeof own.class === 'string' && own.class.includes('disabled:'));

  const resolvedClass = () => {
    const parts: string[] = [];
    if (typeof own.class === 'string' && own.class.trim()) parts.push(own.class.trim());
    if (!hasExplicitDisabled()) parts.push('disabled:opacity-45');
    return parts.length > 0 ? parts.join(' ') : undefined;
  };

  const resolvedActiveStyle = () => {
    if ('activeStyle' in props) return own.activeStyle;
    if (own.bare || hasExplicitClassActive()) return undefined;
    return { backgroundColor: token('row-pressed') };
  };

  return (
    <BaseButton {...rest} class={resolvedClass()} activeStyle={resolvedActiveStyle()}>
      {own.children}
    </BaseButton>
  );
}
