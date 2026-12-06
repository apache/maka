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

import { openUrl, platform, signal, Text, View, WebView } from 'nsh';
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
} from '../../../../../products/maka/workbench/app/ui';

export function WebEmbedBlockView(props: RichNodeViewProps) {
  const draft = signal('');
  const live = signal(false);

  const url = () => (typeof props.node.attrs.url === 'string' ? props.node.attrs.url : '');
  const title = () => (typeof props.node.attrs.title === 'string' ? props.node.attrs.title : '');

  const commitUrl = () => {
    const trimmed = draft().trim();
    if (!trimmed) return;
    const normalized = /^https?:\/\//i.test(trimmed) ? trimmed : `https://${trimmed}`;
    props.updateAttributes({ url: normalized });
    draft.set('');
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
        when={url().length > 0}
        else={
          <View style={{ padding: 12, flexDirection: 'row', alignItems: 'center', gap: 8 }}>
            <Icon name="globe" size={14} color={C.muted} />
            <Input
              value={draft()}
              onChange={({ value }) => draft.set(value)}
              onSubmit={commitUrl}
              placeholder={tr('https://… (Figma, Loom, Docs, Linear, any URL)')}
              style={{ ...captionTextStyle, flex: 1, minWidth: 0, color: C.text }}
            />
            <Button
              accessibilityLabel={tr('Embed URL')}
              onPress={commitUrl}
              style={{
                height: 28,
                paddingHorizontal: 10,
                borderRadius: radius(8),
                backgroundColor: C.raised,
                justifyContent: 'center',
              }}
            >
              <Text style={{ ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium }}>
                {tr('Embed')}
              </Text>
            </Button>
            <Button
              accessibilityLabel={tr('Remove web embed')}
              onPress={() => props.deleteNode()}
              style={{
                width: 28,
                height: 28,
                borderRadius: radius(8),
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon name="trash" size={14} color={C.muted} />
            </Button>
          </View>
        }
      >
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
            <Text
              style={[
                { ...captionTextStyle, color: C.text, flex: 1, minWidth: 0 },
                { numberOfLines: 1 },
              ]}
            >
              {title() || url()}
            </Text>
            <If when={platform.idiom !== 'terminal'}>
              <Button
                accessibilityLabel={
                  live() ? tr('Collapse live embed') : tr('Load live web preview')
                }
                onPress={() => live.set(!live())}
                style={{
                  height: 24,
                  paddingHorizontal: 8,
                  borderRadius: radius(6),
                  backgroundColor: C.raised,
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.text }}>
                  {live() ? tr('Collapse') : tr('Preview')}
                </Text>
              </Button>
            </If>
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
            <WebView src={url()} style={{ width: '100%', height: 320 }} />
          </If>
        </View>
      </If>
    </View>
  );
}
