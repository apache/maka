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

import { inputAction, Text, View } from 'nsh';
import type {
  ComposerSendStatus,
  ComposerSession,
} from '../../../../packages/plugin-sdk/src/composer-view.js';
import { appearance } from './appearance';
import { MessageQuotes } from './MessageQuotes';
import { Icon } from './Icon';
import { AgentLoader } from './Loading';
import { tr } from './locale';
import {
  Button,
  FONT_SIZES,
  PILL,
  resolveControlStyle,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadingTextStyle,
  resolveThemeNominalRadius,
  Tooltip,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';

export function PendingMessage(props: {
  session: Pick<
    ComposerSession,
    'connected' | 'retrySend' | 'editSend' | 'checkSend' | 'dismissSend'
  >;
  message: ComposerSendStatus;
}) {
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const session = props.session;
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const warningFg = () => {
    const t = theme();
    return resolveReadableToneAcross(
      t.colors.warning,
      [t.surfaces.panel.background, t.surfaces.group.background],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  const interactiveBgs = () => {
    const t = theme();
    const panelBg = t.surfaces.panel.background;
    const groupBg = t.surfaces.group.background;
    return [
      panelBg,
      resolveOpaqueLayer(t.surfaces.panel.states.hover, panelBg),
      resolveOpaqueLayer(t.surfaces.panel.states.press, panelBg),
      groupBg,
      resolveOpaqueLayer(t.surfaces.group.states.hover, groupBg),
      resolveOpaqueLayer(t.surfaces.group.states.press, groupBg),
    ];
  };
  const accentActionFg = () => {
    const t = theme();
    return resolveReadableToneAcross(t.colors.accentText, interactiveBgs(), {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const dismissIconFg = () => {
    const t = theme();
    return resolveReadableToneAcross(t.colors.muted, interactiveBgs(), {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const canEditInComposer = () =>
    props.message.retryable &&
    (props.message.text !== '' ||
      props.message.attachments.length > 0 ||
      (props.message.quotes?.length ?? 0) > 0);
  return (
    <View
      style={{
        padding: theme().terminal ? 16 : 12,
        gap: theme().terminal ? 8 : 6,
      }}
    >
      <MessageQuotes quotes={() => props.message.quotes ?? []} />
      <If when={props.message.text !== ''}>
        <Text
          style={[
            {
              ...resolveReadingTextStyle(theme(), {
                chatLineSpacing: appearance.chatLineSpacing(),
              }),
              color: theme().colors.text,
            },
            { numberOfLines: 4, userSelect: 'text' },
          ]}
        >
          {props.message.text}
        </Text>
      </If>
      <If when={props.message.attachments.length > 0}>
        <Text
          style={[
            { ...captionStyle(), color: theme().colors.secondary },
            { numberOfLines: 2, userSelect: 'text' },
          ]}
        >
          {props.message.attachments.map((file) => file.name).join(', ')}
        </Text>
      </If>
      <View
        role={props.message.busy ? 'status' : undefined}
        style={{ flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap', gap: 8 }}
      >
        <If when={props.message.busy}>
          <AgentLoader
            state={() => 'waiting'}
            size={14}
            surface={() => theme().surfaces.group.background}
            color={() => theme().colors.muted}
            nudgeY={0}
          />
        </If>
        <Text
          style={{
            ...captionStyle(),
            flex: 1,
            minWidth: 160,
            color:
              props.message.state === 'failed' || props.message.state === 'unknown'
                ? warningFg()
                : theme().colors.muted,
          }}
        >
          {props.message.detail}
        </Text>
        <If when={canEditInComposer()}>
          <Button
            emphasis="quiet"
            accessibilityLabel={tr('Edit message in composer')}
            onPress={inputAction(session.editSend, props.message.id)}
            style={resolveControlStyle(theme(), { touch: shared.isTouchIdiom() })}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <Text style={{ ...captionStyle(), color: theme().colors.text }}>
              {tr('Edit in composer')}
            </Text>
          </Button>
        </If>
        <If when={props.message.retryable}>
          <Button
            emphasis="quiet"
            accessibilityLabel={tr('Retry message')}
            onPress={inputAction(session.retrySend, props.message.id)}
            disabled={!session.connected() || props.message.busy}
            style={resolveControlStyle(theme(), { touch: shared.isTouchIdiom() })}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <Text style={{ ...captionStyle(), color: accentActionFg() }}>{tr('Retry')}</Text>
          </Button>
        </If>
        <If when={props.message.state === 'unknown'}>
          <Button
            emphasis="quiet"
            accessibilityLabel={tr('Check message status')}
            onPress={inputAction(session.checkSend, props.message.id)}
            disabled={!session.connected() || props.message.busy}
            style={resolveControlStyle(theme(), { touch: shared.isTouchIdiom() })}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <Text style={{ ...captionStyle(), color: accentActionFg() }}>{tr('Check status')}</Text>
          </Button>
        </If>
        <If when={!props.message.busy}>
          <Button
            emphasis="quiet"
            accessibilityLabel={tr('Dismiss message status')}
            tooltip={<Tooltip content={tr('Dismiss message status')} />}
            onPress={inputAction(session.dismissSend, props.message.id)}
            style={{
              width: 32,
              height: 32,
              minHeight: 32,
              paddingHorizontal: 0,
              paddingVertical: 0,
              alignItems: 'center',
              justifyContent: 'center',
              borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), PILL),
            }}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <Icon name="close" color={dismissIconFg()} />
          </Button>
        </If>
      </View>
    </View>
  );
}
