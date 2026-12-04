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

import { Button as BaseButton } from 'nsh/base';

type BaseButtonProps = Parameters<typeof BaseButton>[0];

export type ButtonProps = BaseButtonProps & {
  /** Opt out of the default touch press feedback when a custom overlay handles it. */
  bare?: boolean;
};

/**
 * Touch button primitive over `nsh/base` `Button`.
 * Supplies press and disabled visual feedback by default so interactive touch
 * targets never press silently.
 */
export function Button(props: ButtonProps) {
  const hasExplicitActive = () =>
    Boolean(props.bare) ||
    props.activeStyle !== undefined ||
    (typeof props.class === 'string' && props.class.includes('active:'));
  const hasExplicitDisabled = () =>
    props.disabledStyle !== undefined ||
    (typeof props.class === 'string' && props.class.includes('disabled:'));

  const resolvedClass = () => {
    const parts: string[] = [];
    if (typeof props.class === 'string' && props.class.trim()) parts.push(props.class.trim());
    if (!hasExplicitActive()) parts.push('active:opacity-65');
    if (!hasExplicitDisabled()) parts.push('disabled:opacity-45');
    return parts.length > 0 ? parts.join(' ') : undefined;
  };

  return (
    <BaseButton
      ref={props.ref}
      class={resolvedClass()}
      testID={props.testID}
      role={props.role}
      accessibilityLabel={props.accessibilityLabel}
      accessibilityHint={props.accessibilityHint}
      accessibilityDescription={props.accessibilityDescription}
      accessibilityState={props.accessibilityState}
      tooltip={props.tooltip}
      hitSlop={props.hitSlop}
      disabled={props.disabled}
      selected={props.selected}
      busy={props.busy}
      style={props.style}
      selectedStyle={props.selectedStyle}
      hoverStyle={props.hoverStyle}
      activeStyle={props.activeStyle}
      focusStyle={props.focusStyle}
      focusVisibleStyle={props.focusVisibleStyle}
      disabledStyle={props.disabledStyle}
      onPress={props.onPress}
      onPressDown={props.onPressDown}
      onPressUp={props.onPressUp}
      onMouseEnter={props.onMouseEnter}
      onMouseLeave={props.onMouseLeave}
      onLayout={props.onLayout}
    >
      {props.children}
    </BaseButton>
  );
}
