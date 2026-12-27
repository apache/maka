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

import { type JSX, Text, View } from 'nsh';
import type {
  UiContext,
  UiHost,
  UiToolProps,
} from '../../../../packages/plugin-sdk/src/workbench.js';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import {
  Button,
  C,
  captionTextStyle,
  fontWeights,
  isTouchIdiom,
  quietFocusStyle,
  sheetStyle,
  lineWidth as uiLineWidth,
  radius as uiRadius,
} from '../../../../products/maka/workbench/app/ui';
import { formatHostLabel, validateStrictHttpUrl } from '../urlSecurity';
import type { BrowserTranslator } from './i18n';

interface ParsedBrowserOpenPayload {
  readonly ok: boolean;
  readonly url: string | null;
  readonly title: string | null;
  readonly error: string | null;
}

function parsePayload(raw: unknown): ParsedBrowserOpenPayload {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    return { ok: false, url: null, title: null, error: null };
  }
  const obj = raw as Record<string, unknown>;
  const rawUrl = typeof obj.url === 'string' ? obj.url : null;
  const validated = rawUrl ? validateStrictHttpUrl(rawUrl) : null;
  const url = validated?.ok ? validated.url : null;
  const title = typeof obj.title === 'string' && obj.title.trim() ? obj.title.trim() : null;
  const error = typeof obj.error === 'string' && obj.error.trim() ? obj.error.trim() : null;
  const queued = obj.queued === true && url !== null;
  const ok = obj.ok === false ? queued : url !== null;
  return { ok, url, title, error };
}

export function BrowserToolCard(
  props: UiToolProps & {
    readonly uiContext: UiContext<UiHost, JSX.Element>;
    readonly t: BrowserTranslator;
    readonly openInBrowser: (url: string, title: string | undefined, sessionId: string) => void;
  },
) {
  // Render only on the tool result so ToolCard does not display duplicate cards for arguments and result.
  if (props.field !== 'result') return null;

  const { uiContext, t, openInBrowser } = props;
  const theme = uiContext.ui?.theme;
  const colors = theme ? theme.colors : C;
  const rad = (n: number) => (theme ? theme.radius(n) : uiRadius(n));
  const lw = () => (theme ? theme.lineWidth() : uiLineWidth());
  const payload = parsePayload(props.value);

  const globeColor = () => (payload.ok ? colors.accentText : colors.warning);
  const renderGlobe = () =>
    uiContext.ui ? (
      uiContext.ui.icon('globe', { size: 14, color: globeColor })
    ) : (
      <Icon name="globe" size={14} color={globeColor()} />
    );

  return (
    <View
      style={{
        ...sheetStyle(10),
        flexDirection: 'row',
        alignItems: 'center',
        paddingHorizontal: 10,
        paddingVertical: 8,
        gap: 10,
      }}
    >
      {renderGlobe()}
      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
        <Text
          style={[
            {
              ...captionTextStyle,
              color: payload.ok ? colors.text : colors.danger,
              fontWeight: fontWeights.medium,
            },
            { numberOfLines: 1 },
          ]}
        >
          {payload.ok
            ? (payload.title ?? (payload.url ? formatHostLabel(payload.url) : t('toolCardTitle')))
            : t('toolCardFailed')}
        </Text>
        <Text style={[{ ...captionTextStyle, color: colors.muted }, { numberOfLines: 1 }]}>
          {payload.ok ? (payload.url ?? '') : (payload.error ?? t('invalidUrlGeneric'))}
        </Text>
      </View>
      <If when={payload.ok && payload.url !== null}>
        <Button
          accessibilityLabel={t('toolCardOpenButton')}
          onPress={() => {
            if (!payload.url) return;
            openInBrowser(payload.url, payload.title ?? undefined, props.sessionId);
          }}
          focusStyle={quietFocusStyle()}
          style={{
            height: isTouchIdiom() ? 36 : 26,
            paddingHorizontal: 10,
            borderRadius: rad(6),
            borderWidth: lw(),
            borderColor: colors.lineSoft,
            backgroundColor: colors.panel,
            alignItems: 'center',
            justifyContent: 'center',
            flexShrink: 0,
          }}
        >
          <Text style={{ ...captionTextStyle, color: colors.text }}>{t('toolCardOpenButton')}</Text>
        </Button>
      </If>
    </View>
  );
}
