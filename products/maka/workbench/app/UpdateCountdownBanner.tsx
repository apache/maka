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

import { cleanup, effect, openUrl, platform, signal, Text, View, windowSize } from 'nsh';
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
  interactiveTransition,
  lineWidth,
  PILL,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
} from './ui';
import {
  extractPreUpdateHighlights,
  extractPreUpdateReleaseUrl,
  sanitizeWhatsNewExternalUrl,
} from './whatsNewCore';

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
  const matchedAvailable = () => {
    const available = appUpdater.snapshot()?.available;
    const targetVersion = version();
    if (!available || !targetVersion || available.version !== targetVersion) return null;
    return available;
  };
  const highlights = () =>
    extractPreUpdateHighlights(matchedAvailable(), 2, 90).map((text, index) => ({
      id: `${index}:${text}`,
      text,
    }));
  const releaseUrl = () => extractPreUpdateReleaseUrl(matchedAvailable());
  const openReleaseNotes = () => {
    const safe = sanitizeWhatsNewExternalUrl(releaseUrl());
    if (!safe) return;
    void openUrl(safe).catch(() => undefined);
  };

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
          },
          { pointerEvents: 'auto' },
        ]}
      >
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10 }}>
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
              <Text style={{ ...captionTextStyle, color: C.secondary }}>
                {tr('Skip this time')}
              </Text>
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
        <If when={highlights().length > 0 || releaseUrl() !== null}>
          <View
            style={{
              marginTop: 8,
              paddingTop: 8,
              borderTopWidth: lineWidth(),
              borderTopColor: C.lineSoft,
              gap: 4,
            }}
          >
            <Each of={highlights()} key={(item) => item.id}>
              {(item) => (
                <View style={{ flexDirection: 'row', alignItems: 'flex-start', gap: 6 }}>
                  <Text style={{ ...captionTextStyle, color: C.muted }}>·</Text>
                  <Text
                    style={[
                      { ...captionTextStyle, color: C.secondary, flex: 1, minWidth: 0 },
                      { numberOfLines: 1, textOverflow: 'ellipsis' },
                    ]}
                  >
                    {item().text}
                  </Text>
                </View>
              )}
            </Each>
            <If when={releaseUrl() !== null}>
              <View style={{ flexDirection: 'row', alignItems: 'center' }}>
                <Button
                  accessibilityLabel={tr('Full release notes')}
                  onPress={openReleaseNotes}
                  style={{
                    ...interactiveTransition(),
                    height: 22,
                    paddingHorizontal: 6,
                    borderRadius: radius(PILL),
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 3,
                  }}
                  hoverStyle={quietHoverStyle()}
                  activeStyle={quietActiveStyle()}
                  focusStyle={quietFocusStyle()}
                >
                  <Text style={{ ...captionTextStyle, color: C.accentText }}>
                    {tr('Full release notes')}
                  </Text>
                  <Icon name="arrow" size={11} color={C.accentText} />
                </Button>
              </View>
            </If>
          </View>
        </If>
      </View>
    </If>
  );
}
