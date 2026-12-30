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
import {
  Button,
  FONT_WEIGHTS,
  MakaUiProvider,
  proportionalLineHeight,
  resolveListRowDangerRecipe,
  Surface,
  UiIcon,
  useResolvedTheme,
} from '@maka-agent/ui';
import type {
  UiContext,
  UiHost,
  UiToolProps,
} from '../../../../packages/plugin-sdk/src/workbench.js';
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

function BrowserToolCardBody(props: {
  readonly payload: ParsedBrowserOpenPayload;
  readonly sessionId: string;
  readonly t: BrowserTranslator;
  readonly openInBrowser: (url: string, title: string | undefined, sessionId: string) => void;
}) {
  const { payload, t, openInBrowser } = props;
  const theme = () => useResolvedTheme();
  const titleSize = () => theme().typography.fontSizes.secondary;
  const detailSize = () => theme().typography.fontSizes.small;

  return (
    <Surface
      level="sheet"
      radius={10}
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        paddingHorizontal: 10,
        paddingVertical: 8,
        gap: 10,
      }}
    >
      <UiIcon
        name="globe"
        size={14}
        color={() => (payload.ok ? theme().colors.accentText : theme().colors.warning)}
      />
      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
        <Text
          style={{
            fontSize: titleSize(),
            lineHeight: proportionalLineHeight(titleSize(), theme().terminal),
            color: payload.ok
              ? theme().colors.text
              : resolveListRowDangerRecipe(theme()).foregroundColor,
            fontWeight: FONT_WEIGHTS.medium,
            numberOfLines: 1,
          }}
        >
          {payload.ok
            ? (payload.title ?? (payload.url ? formatHostLabel(payload.url) : t('toolCardTitle')))
            : t('toolCardFailed')}
        </Text>
        <Text
          style={{
            fontSize: detailSize(),
            lineHeight: proportionalLineHeight(detailSize(), theme().terminal),
            color: theme().colors.muted,
            numberOfLines: 1,
          }}
        >
          {payload.ok ? (payload.url ?? '') : (payload.error ?? t('invalidUrlGeneric'))}
        </Text>
      </View>
      <If when={payload.ok && payload.url !== null}>
        <Button
          emphasis="default"
          tone="neutral"
          size="sm"
          label={t('toolCardOpenButton')}
          accessibilityLabel={t('toolCardOpenButton')}
          fill={theme().surfaces.panel.background}
          onPress={() => {
            if (!payload.url) return;
            openInBrowser(payload.url, payload.title ?? undefined, props.sessionId);
          }}
        />
      </If>
    </Surface>
  );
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

  const payload = parsePayload(props.value);
  const ui = props.uiContext.ui;

  if (ui) {
    return (
      <MakaUiProvider runtime={ui}>
        <BrowserToolCardBody
          payload={payload}
          sessionId={props.sessionId}
          t={props.t}
          openInBrowser={props.openInBrowser}
        />
      </MakaUiProvider>
    );
  }

  return (
    <BrowserToolCardBody
      payload={payload}
      sessionId={props.sessionId}
      t={props.t}
      openInBrowser={props.openInBrowser}
    />
  );
}
