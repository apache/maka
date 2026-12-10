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

import { cleanup, effect, platform, signal, Text, View, windowSize } from 'nsh';
import { appUpdater, remainingCountdownSeconds } from './appUpdater';
import { PANEL_INSET } from './chrome';
import { Icon } from './Icon';
import { tr } from './locale';
import {
  actionFocusStyle,
  Button,
  C,
  captionTextStyle,
  floatingStyle,
  fontSizes,
  fontWeights,
  PILL,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
} from './ui';

export function UpdateCountdownBanner() {
  appUpdater.init();
  const nowMs = signal(Date.now());
  const busy = signal(false);

  effect(() => {
    const active = appUpdater.countdown();
    if (!active) {
      busy.set(false);
      return;
    }
    nowMs.set(Date.now());
    const timer = setInterval(() => {
      nowMs.set(Date.now());
    }, 500);
    cleanup(() => clearInterval(timer));
  });

  const activeCountdown = () =>
    platform.idiom !== 'terminal' && appUpdater.supported ? appUpdater.countdown() : null;

  const remaining = () => remainingCountdownSeconds(activeCountdown(), nowMs());

  const version = () => activeCountdown()?.version ?? '';

  const skipThisTime = () => {
    if (busy()) return;
    busy.set(true);
    void appUpdater.cancelScheduledRestart().finally(() => busy.set(false));
  };

  const restartNow = () => {
    if (busy()) return;
    busy.set(true);
    void appUpdater.installAndRestart().finally(() => busy.set(false));
  };

  return (
    <If when={activeCountdown() !== null}>
      <View
        style={[
          {
            ...floatingStyle(),
            position: 'absolute',
            bottom: PANEL_INSET + 12,
            left: PANEL_INSET + 12,
            zIndex: 85,
            maxWidth: Math.min(420, Math.max(260, windowSize().width - 32)),
            paddingHorizontal: 12,
            paddingVertical: 10,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 10,
          },
          { pointerEvents: 'auto' },
        ]}
      >
        <View
          style={{
            width: 26,
            height: 26,
            borderRadius: radius(13),
            flexShrink: 0,
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: C.action,
          }}
        >
          <Icon name="download" size={14} color={C.onAction} />
        </View>
        <Text
          style={{
            fontSize: fontSizes.secondary,
            lineHeight: 18,
            color: C.text,
            flex: 1,
            minWidth: 0,
          }}
        >
          {tr('Restarting in {seconds}s to update to {version}', {
            seconds: String(remaining()),
            version: version(),
          })}
        </Text>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 0 }}>
          <Button
            accessibilityLabel={tr('Skip this time')}
            disabled={busy()}
            onPress={skipThisTime}
            style={{
              height: 26,
              paddingHorizontal: 10,
              borderRadius: radius(PILL),
              alignItems: 'center',
              justifyContent: 'center',
            }}
            hoverStyle={quietHoverStyle()}
            activeStyle={quietActiveStyle()}
            focusStyle={quietFocusStyle()}
          >
            <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('Skip this time')}</Text>
          </Button>
          <Button
            accessibilityLabel={tr('Restart now')}
            disabled={busy()}
            onPress={restartNow}
            style={{
              height: 26,
              paddingHorizontal: 10,
              borderRadius: radius(PILL),
              alignItems: 'center',
              justifyContent: 'center',
              backgroundColor: C.action,
            }}
            hoverStyle={{ backgroundColor: C.actionHover }}
            focusStyle={actionFocusStyle()}
            activeStyle={{ opacity: 0.85 }}
          >
            <Text
              style={{ ...captionTextStyle, fontWeight: fontWeights.medium, color: C.onAction }}
            >
              {tr('Restart now')}
            </Text>
          </Button>
        </View>
      </View>
    </If>
  );
}
