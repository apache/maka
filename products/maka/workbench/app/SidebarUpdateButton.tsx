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

import { cleanup, effect, platform, signal, Text, View } from 'nsh';
import { Popover } from './Workbench';
import { appUpdater } from './appUpdater';
import { Icon } from './Icon';
import { LoadingIndicator } from './Loading';
import { currentLocale, tr } from './locale';
import {
  Button,
  actionFocusStyle,
  C,
  captionTextStyle,
  floatingStyle,
  interactiveTransition,
  PILL,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  textTooltip,
  fontSizes,
  fontWeights,
} from './ui';
import { extractPreUpdateHighlights, extractPreUpdateReleaseUrl } from './whatsNewCore';
import { openReleaseNotesUrl } from './whatsNewState';
export function SidebarUpdateButton() {
  appUpdater.init();
  const open = signal(false);
  let alive = true;
  const setOpen = (next: boolean) => {
    if (!alive) return;
    open.set(next);
  };
  cleanup(() => {
    alive = false;
  });
  effect(() => {
    if (!appUpdater.sidebarVisible() || appUpdater.snapshot()?.status === 'installing') {
      if (open()) setOpen(false);
    }
  });

  const version = () => appUpdater.snapshot()?.available?.version ?? '';
  const installing = () => appUpdater.snapshot()?.status === 'installing';
  const highlights = () =>
    extractPreUpdateHighlights(appUpdater.snapshot()?.available, 2, currentLocale()).map(
      (text, index) => ({
        id: `${index}:${text}`,
        text,
      }),
    );
  const releaseUrl = () => extractPreUpdateReleaseUrl(appUpdater.snapshot()?.available);
  const openReleaseNotes = () => {
    const url = releaseUrl();
    if (!url) return;
    void openReleaseNotesUrl(url).then((opened) => {
      if (opened) setOpen(false);
    });
  };
  const tooltip = () => {
    if (open()) return undefined;
    if (installing()) return tr('Stopping Maka Host and applying update…');
    return version()
      ? tr('Restart to update to {version}', { version: version() })
      : tr('Restart to update');
  };
  const label = () =>
    installing()
      ? tr('Stopping Maka Host and applying update…')
      : version()
        ? tr('Restart to update to {version}', { version: version() })
        : tr('Restart to update');

  const restart = () => {
    setOpen(false);
    void appUpdater.installAndRestart().then(() => {
      const state = appUpdater.snapshot();
      if (state?.status === 'ready' && state.error) setOpen(true);
    });
  };

  return (
    <If when={platform.idiom !== 'terminal' && appUpdater.sidebarVisible()}>
      <Popover
        open={open()}
        onOpenChange={({ open: next }) => {
          setOpen(next);
          if (next) appUpdater.refreshReady();
        }}
        closeOnEscape
        closeOnPressOutside
        placement="top"
        align="end"
        offset={8}
        margin={8}
        popupStyle={{
          ...floatingStyle(),
          width: 296,
          padding: 12,
          gap: 10,
        }}
        trigger={
          <Button
            accessibilityLabel={label()}
            tooltip={textTooltip(tooltip)}
            disabled={installing()}
            style={{
              width: 28,
              height: 28,
              borderRadius: radius(PILL),
              flexShrink: 0,
              alignItems: 'center',
              justifyContent: 'center',
              backgroundColor: C.action,
            }}
            hoverStyle={{ backgroundColor: C.actionHover }}
            focusStyle={actionFocusStyle()}
            activeStyle={{ opacity: 0.85 }}
          >
            <If when={installing()} else={<Icon name="download" size={15} color={C.onAction} />}>
              <LoadingIndicator
                size={15}
                color={C.onAction}
                label={tr('Stopping Maka Host and applying update…')}
              />
            </If>
          </Button>
        }
      >
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 8,
          }}
        >
          <Text
            style={[
              {
                fontSize: fontSizes.secondary,
                lineHeight: 18,
                fontWeight: fontWeights.medium,
                color: C.text,
                flexShrink: 1,
              },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {version() ? `Maka ${version()}` : tr('Restart to update')}
          </Text>
          <If when={appUpdater.snapshot()?.channel === 'nightly'}>
            <Text
              style={{ fontSize: fontSizes.caption, lineHeight: 16, color: C.muted, flexShrink: 0 }}
            >
              Nightly
            </Text>
          </If>
        </View>
        <Text style={{ ...captionTextStyle, lineHeight: 18, color: C.secondary }}>
          {tr(
            'Update {version} is ready. Maka Host will restart to apply it; active runs resume automatically.',
            { version: version() },
          )}
        </Text>
        <If when={highlights().length > 0}>
          <View style={{ gap: 4 }}>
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
          </View>
        </If>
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
        <If when={!!appUpdater.snapshot()?.error}>
          <Text style={{ ...captionTextStyle, lineHeight: 18, color: C.danger }}>
            {appUpdater.snapshot()?.error ?? ''}
          </Text>
        </If>
        <View
          style={{ flexDirection: 'row', alignItems: 'center', justifyContent: 'flex-end', gap: 6 }}
        >
          <Button
            accessibilityLabel={tr('Later')}
            onPress={() => setOpen(false)}
            style={{
              height: 28,
              paddingHorizontal: 10,
              borderRadius: radius(PILL),
              alignItems: 'center',
              justifyContent: 'center',
            }}
            focusStyle={quietFocusStyle()}
          >
            <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('Later')}</Text>
          </Button>
          <Button
            accessibilityLabel={tr('Restart to update')}
            onPress={restart}
            style={{
              height: 28,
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
              {tr('Restart to update')}
            </Text>
          </Button>
        </View>
      </Popover>
    </If>
  );
}
