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
  floatingSurfaceStyle,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  PILL,
  resolveButtonRecipe,
  resolveSurfaceStatusForeground,
  Tooltip,
  useResolvedTheme,
} from '@maka-agent/ui';
import { extractPreUpdateHighlights, extractPreUpdateReleaseUrl } from './whatsNewCore';
import { openReleaseNotesUrl } from './whatsNewState';
export function SidebarUpdateButton(props: { updater?: typeof appUpdater } = {}) {
  const updater = props.updater ?? appUpdater;
  updater.init();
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
    if (!updater.sidebarVisible() || updater.snapshot()?.status === 'installing') {
      if (open()) setOpen(false);
    }
  });

  const version = () => updater.snapshot()?.available?.version ?? '';
  const installing = () => updater.snapshot()?.status === 'installing';
  const highlights = () =>
    extractPreUpdateHighlights(updater.snapshot()?.available, 2, currentLocale()).map(
      (text, index) => ({
        id: `${index}:${text}`,
        text,
      }),
    );
  const releaseUrl = () => extractPreUpdateReleaseUrl(updater.snapshot()?.available);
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

  const theme = () => useResolvedTheme();
  const triggerIconColor = () =>
    resolveButtonRecipe(theme(), {
      emphasis: 'primary',
      size: 'sm',
      surface: 'canvas',
      disabled: installing(),
    }).iconColor;
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });

  const restart = () => {
    setOpen(false);
    void updater.installAndRestart().then(() => {
      const state = updater.snapshot();
      if (state?.status === 'ready' && state.error) setOpen(true);
    });
  };

  return (
    <If when={platform.idiom !== 'terminal' && updater.sidebarVisible()}>
      <Popover
        open={open()}
        onOpenChange={({ open: next }) => {
          setOpen(next);
          if (next) updater.refreshReady();
        }}
        closeOnEscape
        closeOnPressOutside
        placement="top"
        align="end"
        offset={8}
        margin={8}
        popupStyle={{
          ...floatingSurfaceStyle(theme(), { padding: 12 }),
          width: 296,
          gap: 10,
        }}
        trigger={
          <Button
            emphasis="primary"
            size="sm"
            surface="canvas"
            accessibilityLabel={label()}
            tooltip={tooltip() ? <Tooltip content={tooltip()!} /> : undefined}
            disabled={installing()}
            style={{
              width: 28,
              height: 28,
              minHeight: 28,
              paddingHorizontal: 0,
              paddingVertical: 0,
              borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
              flexShrink: 0,
            }}
          >
            <If
              when={installing()}
              else={<Icon name="download" size={15} color={triggerIconColor()} />}
            >
              <LoadingIndicator
                size={15}
                color={triggerIconColor()}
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
                fontSize: FONT_SIZES.secondary,
                lineHeight: 18,
                fontWeight: FONT_WEIGHTS.medium,
                color: theme().surfaces.floating.foregrounds.text,
                flexShrink: 1,
              },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {version() ? `Maka ${version()}` : tr('Restart to update')}
          </Text>
          <If when={updater.snapshot()?.channel === 'nightly'}>
            <Text
              style={{
                fontSize: FONT_SIZES.caption,
                lineHeight: 16,
                color: theme().surfaces.floating.foregrounds.muted,
                flexShrink: 0,
              }}
            >
              Nightly
            </Text>
          </If>
        </View>
        <Text
          style={{
            ...captionStyle(),
            color: theme().surfaces.floating.foregrounds.secondary,
          }}
        >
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
          </View>
        </If>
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
        <If when={!!updater.snapshot()?.error}>
          <Text
            style={{
              ...captionStyle(),
              color: resolveSurfaceStatusForeground(theme(), 'floating', 'danger'),
            }}
          >
            {updater.snapshot()?.error ?? ''}
          </Text>
        </If>
        <View
          style={{ flexDirection: 'row', alignItems: 'center', justifyContent: 'flex-end', gap: 6 }}
        >
          <Button
            emphasis="quiet"
            size="sm"
            accessibilityLabel={tr('Later')}
            onPress={() => setOpen(false)}
            style={{
              minHeight: 28,
              height: 28,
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
              {tr('Later')}
            </Text>
          </Button>
          <Button
            emphasis="primary"
            size="sm"
            accessibilityLabel={tr('Restart to update')}
            onPress={restart}
            style={{
              minHeight: 28,
              height: 28,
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
              {tr('Restart to update')}
            </Text>
          </Button>
        </View>
      </Popover>
    </If>
  );
}
