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
  C,
  captionTextStyle,
  fontWeights,
  lineWidth,
  radius,
  stateLayer,
} from '../../../../../products/maka/workbench/app/ui';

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

    return (
      <View
        style={{
          marginVertical: 8,
          borderRadius: radius(12),
          borderWidth: lineWidth(),
          borderColor: props.selected ? C.accent : C.lineSoft,
          backgroundColor: C.card,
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
                  borderBottomWidth: live() ? lineWidth() : 0,
                  borderBottomColor: C.lineSoft,
                }}
              >
                <Icon name="globe" size={14} color={C.accentText} />
                <View style={{ flex: 1, minWidth: 0, gap: 1 }}>
                  <Text
                    style={[
                      { ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {title()}
                  </Text>
                  <Text style={[{ ...captionTextStyle, color: C.muted }, { numberOfLines: 1 }]}>
                    {url()}
                  </Text>
                </View>

                <If when={platform.idiom !== 'terminal'}>
                  <Button
                    accessibilityLabel={
                      live() ? tr('Collapse web embed') : tr('Load interactive page')
                    }
                    onPress={() => live.set(!live())}
                    style={{
                      height: 24,
                      paddingHorizontal: 8,
                      borderRadius: radius(6),
                      backgroundColor: live() ? stateLayer('selected') : C.raised,
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Text
                      style={{ ...captionTextStyle, color: live() ? C.accentText : C.secondary }}
                    >
                      {live() ? tr('Hide') : tr('Preview')}
                    </Text>
                  </Button>
                </If>

                <If when={live() && platform.idiom !== 'terminal'}>
                  <Button
                    accessibilityLabel={tr('Cycle embed height')}
                    onPress={() => heightIdx.set((heightIdx() + 1) % HEIGHTS.length)}
                    style={{
                      width: 24,
                      height: 24,
                      borderRadius: radius(6),
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Icon name="expand" size={12} color={C.secondary} />
                  </Button>
                </If>

                <If when={Boolean(callbacks?.quoteWeb)}>
                  <Button
                    accessibilityLabel={tr('Quote webpage to Agent')}
                    onPress={() => callbacks?.quoteWeb?.({ url: url(), title: title() })}
                    style={{
                      height: 24,
                      paddingHorizontal: 7,
                      borderRadius: radius(6),
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Text style={{ ...captionTextStyle, color: C.accentText }}>{tr('Quote')}</Text>
                  </Button>
                </If>

                <Button
                  accessibilityLabel={tr('Edit web embed')}
                  onPress={openEdit}
                  style={{
                    width: 24,
                    height: 24,
                    borderRadius: radius(6),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon name="edit" size={12} color={C.secondary} />
                </Button>

                <Button
                  accessibilityLabel={tr('Copy URL')}
                  onPress={copyUrl}
                  style={{
                    width: 24,
                    height: 24,
                    borderRadius: radius(6),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon name={copied() ? 'check' : 'copy'} size={12} color={C.secondary} />
                </Button>

                <Button
                  accessibilityLabel={tr('Open in browser')}
                  onPress={() => void openUrl(url())}
                  style={{
                    width: 24,
                    height: 24,
                    borderRadius: radius(6),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon name="link" size={13} color={C.secondary} />
                </Button>

                <Button
                  accessibilityLabel={tr('Remove web embed')}
                  onPress={() => props.deleteNode()}
                  style={{
                    width: 24,
                    height: 24,
                    borderRadius: radius(6),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon name="trash" size={13} color={C.muted} />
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
              <Icon name="globe" size={14} color={C.muted} />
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
                  ...captionTextStyle,
                  flex: 1,
                  height: 28,
                  paddingHorizontal: 8,
                  borderRadius: radius(6),
                  backgroundColor: C.panel,
                  color: C.text,
                }}
              />
            </View>
            <If when={urlError().length > 0}>
              <Text style={{ ...captionTextStyle, color: C.danger }}>{urlError()}</Text>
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
                  ...captionTextStyle,
                  flex: 1,
                  height: 26,
                  paddingHorizontal: 8,
                  borderRadius: radius(6),
                  backgroundColor: C.panel,
                  color: C.text,
                }}
              />
              <If when={Boolean(url())}>
                <Button
                  accessibilityLabel={tr('Cancel')}
                  onPress={() => editing.set(false)}
                  style={{
                    height: 26,
                    paddingHorizontal: 8,
                    borderRadius: radius(6),
                    justifyContent: 'center',
                  }}
                >
                  <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Cancel')}</Text>
                </Button>
              </If>
              <Button
                accessibilityLabel={tr('Embed webpage')}
                onPress={commitUrl}
                style={{
                  height: 26,
                  paddingHorizontal: 10,
                  borderRadius: radius(6),
                  backgroundColor: C.raised,
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Embed')}</Text>
              </Button>
            </View>
          </View>
        </If>
      </View>
    );
  };
}
