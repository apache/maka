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

import { platform, reduceMotion, View } from 'nsh';
import { Icon } from './Icon';
import { C } from './ui';

export type SidebarStatusKind =
  | 'working'
  | 'waiting'
  | 'to_review'
  | 'done'
  | 'failed'
  | 'muted'
  | 'unread';

export const SIDEBAR_STATUS_DOT_SIZE = 6;
export const SIDEBAR_STATUS_PULSE_MS = 2400;

function statusDotColor(kind: SidebarStatusKind): string {
  switch (kind) {
    case 'working':
    case 'unread':
      return C.accent;
    case 'waiting':
      return C.warning;
    case 'to_review':
      return C.success;
    case 'failed':
      return C.danger;
    case 'done':
    case 'muted':
      return C.muted;
  }
}

export function SidebarStatusDot(props: {
  kind(): SidebarStatusKind;
  pulse?: () => boolean;
  visible?: () => boolean;
  testID?: string;
}) {
  const shouldPulse = () =>
    (props.pulse ? props.pulse() : props.kind() === 'working') &&
    (props.visible?.() ?? true) &&
    !reduceMotion() &&
    platform.idiom !== 'terminal';
  const hollowUnread = () => props.kind() === 'unread' && reduceMotion();

  return (
    <If
      when={props.kind() === 'done'}
      else={
        <View
          testID={props.testID}
          accessibilityElementsHidden
          style={{
            width: SIDEBAR_STATUS_DOT_SIZE,
            height: SIDEBAR_STATUS_DOT_SIZE,
            borderRadius: SIDEBAR_STATUS_DOT_SIZE / 2,
            backgroundColor: hollowUnread() ? 'transparent' : statusDotColor(props.kind()),
            borderWidth: hollowUnread() ? 1.5 : 0,
            borderColor: hollowUnread() ? C.accent : 'transparent',
            flexShrink: 0,
            animationName: shouldPulse() ? 'pulse' : 'none',
            animationDuration: SIDEBAR_STATUS_PULSE_MS,
            animationTimingFunction: 'ease-in-out',
            animationIterationCount: 'infinite',
            animationFrameRate: 30,
          }}
        />
      }
    >
      <View
        testID={props.testID}
        accessibilityElementsHidden
        style={{ alignItems: 'center', justifyContent: 'center', flexShrink: 0 }}
      >
        <Icon name="check" size={14} color={C.muted} />
      </View>
    </If>
  );
}
