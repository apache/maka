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

import { fontScale, platform, safeAreaInsets, Text, token, View, windowSize } from 'nsh';
import { hasLiquidGlass } from 'nsh/mobile';
import { hostStatusKind, hostStatusText, isHostConnected } from '../../state/hostPool';
import { spacing, type } from '../../theme/tokens';
import { StatusDot } from '../../ui';

export function chatTitleWidth(width: number, items: number) {
  // UIKit shifts the title toward the back button if the trailing glass group runs out of space.
  const button = Math.min(62, 55 + Math.max(0, fontScale() - 1) * 32);
  return Math.max(44, width - 2 * (spacing.pageX + button * Math.max(1, items) + 12));
}

export function ChatTitle(props: {
  title: string;
  detail?: string | null;
  rootId: string;
  rightItems: number;
}) {
  const insets = safeAreaInsets();
  const disconnected = () => platform.os === 'ios' && !isHostConnected(props.rootId);
  return (
    <View
      accessible
      role="header"
      accessibilityLabel={[
        props.title,
        props.detail,
        disconnected() && hostStatusText(props.rootId),
      ]
        .filter(Boolean)
        .join(' · ')}
      style={{
        width: hasLiquidGlass
          ? Math.min(
              320,
              chatTitleWidth(windowSize().width - insets().left - insets().right, props.rightItems),
            )
          : undefined,
        flexShrink: 1,
        minWidth: 0,
      }}
    >
      <View
        style={{ flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 6 }}
      >
        <If when={disconnected()}>
          <StatusDot kind={hostStatusKind(props.rootId)} size={7} />
        </If>
        <Text
          maxFontSizeMultiplier={hasLiquidGlass ? 1.3 : undefined}
          style={{
            ...type.headline,
            color: token('glass-foreground'),
            flexShrink: 1,
            numberOfLines: 1,
            textOverflow: 'ellipsis',
          }}
        >
          {props.title}
        </Text>
      </View>
      <If when={props.detail}>
        <Text
          maxFontSizeMultiplier={hasLiquidGlass ? 1.2 : undefined}
          style={{
            ...type.caption,
            color: token('glass-muted'),
            textAlign: 'center',
            numberOfLines: 1,
            textOverflow: 'ellipsis-middle',
          }}
        >
          {props.detail}
        </Text>
      </If>
    </View>
  );
}
