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

import { Clipboard, openUrl, platform, signal, Text, View, WebView } from 'nsh';
import { Input, type RichNodeViewProps } from 'nsh/base';
import { Icon } from '../../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../../products/maka/workbench/app/locale';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  resolveButtonRecipe,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';

const HEIGHTS = [280, 420, 600] as const;

export interface WebEmbedCallbacks {
  quoteWeb?: (payload: { url: string; title: string }) => void;
}

function hostFromUrl(raw: string): string {
  try {
    return new URL(raw).hostname.replace(/^www\./, '');
  } catch {
    return raw;
  }
}

export function createWebEmbedBlockView(callbacks?: WebEmbedCallbacks) {
  return function WebEmbedBlockView(props: RichNodeViewProps) {
    const live = signal(false);
    const editing = signal(false);
    const heightIdx = signal(1);
    const urlDraft = signal('');
    const titleDraft = signal('');
    const copied = signal(false);
    const urlError = signal('');

    const url = () => (typeof props.node.attrs.url === 'string' ? props.node.attrs.url : '');
    const title = () =>
      typeof props.node.attrs.title === 'string' && props.node.attrs.title.trim()
        ? props.node.attrs.title.trim()
        : hostFromUrl(url());

    const parseValidHttpUrl = (raw: string): string | null => {
      const clean = raw.trim();
      if (!clean || /\s/.test(clean)) return null;
      const candidate = /^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(clean) ? clean : `https://${clean}`;
      try {
        const parsed = new URL(candidate);
        if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null;
        if (!parsed.hostname || /\s/.test(parsed.hostname)) return null;
        return parsed.toString();
      } catch {
        return null;
      }
    };

    const openEdit = () => {
      urlDraft.set(url());
      titleDraft.set(typeof props.node.attrs.title === 'string' ? props.node.attrs.title : '');
      urlError.set('');
      editing.set(true);
    };

    const commitUrl = () => {
      const normalized = parseValidHttpUrl(urlDraft());
      if (!normalized) {
        urlError.set(tr('Enter a valid http:// or https:// URL'));
        return;
      }
      urlError.set('');
      const cleanTitle = titleDraft().trim();
      props.updateAttributes({ url: normalized, title: cleanTitle });
      editing.set(false);
    };

    const copyUrl = () => {
      if (!url()) return;
      void Clipboard.writeText(url());
      copied.set(true);
      setTimeout(() => copied.set(false), 1200);
    };

    const theme = () => useResolvedTheme();
    const r = (n: number) => (theme().terminal ? 0 : lookRadius(theme().look, n));
    const caption = () => ({
      fontSize: FONT_SIZES.secondary,
      lineHeight: theme().terminal ? 16 : 20,
    });

    return (
      <View
        style={{
          marginVertical: 8,
          borderRadius: r(12),
          borderWidth: theme().geometry.lineWidth,
          borderColor: props.selected ? theme().colors.accent : theme().colors.lineSoft,
          backgroundColor: theme().surfaces.group.background,
          overflow: 'hidden',
        }}
      >
        <If
          when={!url() || editing()}
          else={
            <View>
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  paddingHorizontal: 10,
                  paddingVertical: 8,
                  gap: 8,
                  borderBottomWidth: live() ? theme().geometry.lineWidth : 0,
                  borderBottomColor: theme().colors.lineSoft,
                }}
              >
                <Icon
                  name="globe"
                  size={14}
                  color={theme().surfaces.group.foregrounds.accentText}
                />
                <View style={{ flex: 1, minWidth: 0, gap: 1 }}>
                  <Text
                    style={[
                      {
                        ...caption(),
                        color: theme().surfaces.group.foregrounds.text,
                        fontWeight: FONT_WEIGHTS.medium,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {title()}
                  </Text>
                  <Text
                    style={[
                      { ...caption(), color: theme().surfaces.group.foregrounds.muted },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {url()}
                  </Text>
                </View>

                <If when={platform.idiom !== 'terminal'}>
                  <Button
                    emphasis={live() ? 'quiet' : 'subtle'}
                    surface="group"
                    size="sm"
                    selected={live()}
                    accessibilityLabel={
                      live() ? tr('Collapse web embed') : tr('Load interactive page')
                    }
                    onPress={() => live.set(!live())}
                    style={{
                      minHeight: 0,
                      height: 24,
                      paddingHorizontal: 8,
                      paddingVertical: 0,
                      borderRadius: r(6),
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Text
                      style={{
                        ...caption(),
                        color: live()
                          ? resolveButtonRecipe(theme(), {
                              emphasis: 'quiet',
                              size: 'sm',
                              surface: 'group',
                              selected: true,
                            }).foregroundColor
                          : theme().surfaces.group.foregrounds.secondary,
                      }}
                    >
                      {live() ? tr('Hide') : tr('Preview')}
                    </Text>
                  </Button>
                </If>

                <If when={live() && platform.idiom !== 'terminal'}>
                  <Button
                    emphasis="quiet"
                    surface="group"
                    size="sm"
                    accessibilityLabel={tr('Cycle embed height')}
                    onPress={() => heightIdx.set((heightIdx() + 1) % HEIGHTS.length)}
                    style={{
                      minHeight: 0,
                      paddingHorizontal: 0,
                      paddingVertical: 0,
                      width: 24,
                      height: 24,
                      borderRadius: r(6),
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Icon
                      name="expand"
                      size={12}
                      color={theme().surfaces.group.foregrounds.secondary}
                    />
                  </Button>
                </If>

                <If when={Boolean(callbacks?.quoteWeb)}>
                  <Button
                    emphasis="quiet"
                    surface="group"
                    size="sm"
                    accessibilityLabel={tr('Quote webpage to Agent')}
                    onPress={() => callbacks?.quoteWeb?.({ url: url(), title: title() })}
                    style={{
                      minHeight: 0,
                      height: 24,
                      paddingHorizontal: 7,
                      paddingVertical: 0,
                      borderRadius: r(6),
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Text
                      style={{ ...caption(), color: theme().surfaces.group.foregrounds.accentText }}
                    >
                      {tr('Quote')}
                    </Text>
                  </Button>
                </If>

                <Button
                  emphasis="quiet"
                  surface="group"
                  size="sm"
                  accessibilityLabel={tr('Edit web embed')}
                  onPress={openEdit}
                  style={{
                    minHeight: 0,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    width: 24,
                    height: 24,
                    borderRadius: r(6),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon
                    name="edit"
                    size={12}
                    color={theme().surfaces.group.foregrounds.secondary}
                  />
                </Button>

                <Button
                  emphasis="quiet"
                  surface="group"
                  size="sm"
                  accessibilityLabel={tr('Copy URL')}
                  onPress={copyUrl}
                  style={{
                    minHeight: 0,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    width: 24,
                    height: 24,
                    borderRadius: r(6),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon
                    name={copied() ? 'check' : 'copy'}
                    size={12}
                    color={theme().surfaces.group.foregrounds.secondary}
                  />
                </Button>

                <Button
                  emphasis="quiet"
                  surface="group"
                  size="sm"
                  accessibilityLabel={tr('Open in browser')}
                  onPress={() => void openUrl(url())}
                  style={{
                    minHeight: 0,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    width: 24,
                    height: 24,
                    borderRadius: r(6),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon
                    name="link"
                    size={13}
                    color={theme().surfaces.group.foregrounds.secondary}
                  />
                </Button>

                <Button
                  emphasis="quiet"
                  surface="group"
                  size="sm"
                  accessibilityLabel={tr('Remove web embed')}
                  onPress={() => props.deleteNode()}
                  style={{
                    minHeight: 0,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    width: 24,
                    height: 24,
                    borderRadius: r(6),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon name="trash" size={13} color={theme().surfaces.group.foregrounds.muted} />
                </Button>
              </View>
              <If when={live() && platform.idiom !== 'terminal'}>
                <WebView src={url()} style={{ width: '100%', height: HEIGHTS[heightIdx()]! }} />
              </If>
            </View>
          }
        >
          <View
            focusable={false}
            onFocusOut={() => {
              if (url() && editing()) editing.set(false);
            }}
            style={{ padding: 10, gap: 8 }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
              <Icon name="globe" size={14} color={theme().surfaces.group.foregrounds.muted} />
              <Input
                value={urlDraft()}
                onChange={({ value }) => {
                  urlDraft.set(value);
                  if (urlError()) urlError.set('');
                }}
                onSubmit={commitUrl}
                onKeyPress={({ key }) => {
                  if (key === 'Escape' && url()) editing.set(false);
                }}
                placeholder="https://example.com"
                autoFocus
                style={{
                  ...caption(),
                  flex: 1,
                  height: 28,
                  paddingHorizontal: 8,
                  borderRadius: r(6),
                  backgroundColor: theme().surfaces.panel.background,
                  color: theme().surfaces.panel.foregrounds.text,
                }}
              />
            </View>
            <If when={urlError().length > 0}>
              <Text
                style={{
                  ...caption(),
                  color: resolveSurfaceStatusForeground(theme(), 'group', 'danger'),
                }}
              >
                {urlError()}
              </Text>
            </If>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
              <Input
                value={titleDraft()}
                onChange={({ value }) => titleDraft.set(value)}
                onSubmit={commitUrl}
                onKeyPress={({ key }) => {
                  if (key === 'Escape' && url()) editing.set(false);
                }}
                placeholder={tr('Optional title…')}
                style={{
                  ...caption(),
                  flex: 1,
                  height: 26,
                  paddingHorizontal: 8,
                  borderRadius: r(6),
                  backgroundColor: theme().surfaces.panel.background,
                  color: theme().surfaces.panel.foregrounds.text,
                }}
              />
              <If when={Boolean(url())}>
                <Button
                  emphasis="quiet"
                  surface="group"
                  size="sm"
                  accessibilityLabel={tr('Cancel')}
                  onPress={() => editing.set(false)}
                  style={{
                    minHeight: 0,
                    height: 26,
                    paddingHorizontal: 8,
                    paddingVertical: 0,
                    borderRadius: r(6),
                    justifyContent: 'center',
                  }}
                >
                  <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.muted }}>
                    {tr('Cancel')}
                  </Text>
                </Button>
              </If>
              <Button
                emphasis="subtle"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Embed webpage')}
                onPress={commitUrl}
                style={{
                  minHeight: 0,
                  height: 26,
                  paddingHorizontal: 10,
                  paddingVertical: 0,
                  borderRadius: r(6),
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.text }}>
                  {tr('Embed')}
                </Text>
              </Button>
            </View>
          </View>
        </If>
      </View>
    );
  };
}
