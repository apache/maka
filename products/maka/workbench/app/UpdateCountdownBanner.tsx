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
import { currentLocale, tr } from './locale';
import {
  Button,
  floatingSurfaceStyle,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  PILL,
  useResolvedTheme,
} from '@maka-agent/ui';
import { extractPreUpdateHighlights, extractPreUpdateReleaseUrl } from './whatsNewCore';
import { openReleaseNotesUrl } from './whatsNewState';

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
    extractPreUpdateHighlights(matchedAvailable(), 2, currentLocale()).map((text, index) => ({
      id: `${index}:${text}`,
      text,
    }));
  const releaseUrl = () => extractPreUpdateReleaseUrl(matchedAvailable());
  const openReleaseNotes = () => {
    const url = releaseUrl();
    if (url) void openReleaseNotesUrl(url);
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

  const theme = () => useResolvedTheme();
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });

  return (
    <If when={activeCountdown() !== null}>
      <View
        style={[
          {
            ...floatingSurfaceStyle(theme()),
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
              borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 13),
              flexShrink: 0,
              alignItems: 'center',
              justifyContent: 'center',
              backgroundColor: theme().colors.action,
            }}
          >
            <Icon name="download" size={14} color={theme().colors.onAction} />
          </View>
          <Text
            style={{
              fontSize: FONT_SIZES.secondary,
              lineHeight: 18,
              color: theme().surfaces.floating.foregrounds.text,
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
              emphasis="quiet"
              size="sm"
              accessibilityLabel={tr('Skip this time')}
              disabled={busy()}
              onPress={skipThisTime}
              style={{
                minHeight: 26,
                height: 26,
                paddingHorizontal: 10,
                paddingVertical: 0,
                borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
              }}
            >
              <Text
                style={{
                  ...captionStyle(),
                  color: theme().surfaces.floating.foregrounds.secondary,
                }}
              >
                {tr('Skip this time')}
              </Text>
            </Button>
            <Button
              emphasis="primary"
              size="sm"
              accessibilityLabel={tr('Restart now')}
              disabled={busy()}
              onPress={restartNow}
              style={{
                minHeight: 26,
                height: 26,
                paddingHorizontal: 10,
                paddingVertical: 0,
                borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
              }}
            >
              <Text
                style={{
                  ...captionStyle(),
                  fontWeight: FONT_WEIGHTS.medium,
                  color: theme().colors.onAction,
                }}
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
              borderTopWidth: theme().geometry.lineWidth,
              borderTopColor: theme().colors.lineSoft,
              gap: 4,
            }}
          >
            <Each of={highlights()} key={(item) => item.id}>
              {(item) => (
                <View style={{ flexDirection: 'row', alignItems: 'flex-start', gap: 6 }}>
                  <Text
                    style={{
                      ...captionStyle(),
                      color: theme().surfaces.floating.foregrounds.muted,
                    }}
                  >
                    ·
                  </Text>
                  <Text
                    style={[
                      {
                        ...captionStyle(),
                        color: theme().surfaces.floating.foregrounds.secondary,
                        flex: 1,
                        minWidth: 0,
                      },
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
                  emphasis="quiet"
                  size="sm"
                  accessibilityLabel={tr('Full release notes')}
                  onPress={openReleaseNotes}
                  style={{
                    minHeight: 22,
                    height: 22,
                    paddingHorizontal: 6,
                    paddingVertical: 0,
                    borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
                    gap: 3,
                  }}
                >
                  <Text
                    style={{
                      ...captionStyle(),
                      color: theme().surfaces.floating.foregrounds.accentText,
                    }}
                  >
                    {tr('Full release notes')}
                  </Text>
                  <Icon
                    name="arrow"
                    size={11}
                    color={theme().surfaces.floating.foregrounds.accentText}
                  />
                </Button>
              </View>
            </If>
          </View>
        </If>
      </View>
    </If>
  );
}
