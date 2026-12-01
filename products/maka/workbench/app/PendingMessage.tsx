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

import { inputAction, platform, Text, View } from 'nsh';
import { Button } from 'nsh/base';
import type {
  ComposerSendStatus,
  ComposerSession,
} from '../../../../packages/plugin-sdk/src/composer-view.js';
import { MessageQuotes } from './MessageQuotes';
import { Icon } from './Icon';
import { LoadingIndicator } from './Loading';
import { tr } from './locale';
import {
  C,
  captionTextStyle,
  controlFocusStyle,
  controlStyle,
  readingTextStyle,
  textTooltip,
} from './ui';

export function PendingMessage(props: {
  session: Pick<
    ComposerSession,
    'connected' | 'retrySend' | 'editSend' | 'checkSend' | 'dismissSend'
  >;
  message: ComposerSendStatus;
}) {
  const session = props.session;
  const canEditInComposer = () =>
    props.message.retryable &&
    (props.message.text !== '' ||
      props.message.attachments.length > 0 ||
      (props.message.quotes?.length ?? 0) > 0);
  return (
    <View
      style={{
        padding: platform.idiom === 'terminal' ? 16 : 12,
        gap: platform.idiom === 'terminal' ? 8 : 6,
      }}
    >
      <MessageQuotes quotes={() => props.message.quotes ?? []} />
      <If when={props.message.text !== ''}>
        <Text
          style={[
            { ...readingTextStyle(), color: C.text },
            { numberOfLines: 4, userSelect: 'text' },
          ]}
        >
          {props.message.text}
        </Text>
      </If>
      <If when={props.message.attachments.length > 0}>
        <Text
          style={[
            { ...captionTextStyle, color: C.secondary },
            { numberOfLines: 2, userSelect: 'text' },
          ]}
        >
          {props.message.attachments.map((file) => file.name).join(', ')}
        </Text>
      </If>
      <View style={{ flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap', gap: 8 }}>
        <If when={props.message.busy}>
          <LoadingIndicator color={C.muted} />
        </If>
        <Text
          style={{
            ...captionTextStyle,
            flex: 1,
            minWidth: 160,
            color:
              props.message.state === 'failed' || props.message.state === 'unknown'
                ? C.warning
                : C.muted,
          }}
        >
          {props.message.detail}
        </Text>
        <If when={canEditInComposer()}>
          <Button
            accessibilityLabel={tr('Edit message in composer')}
            onPress={inputAction(session.editSend, props.message.id)}
            style={controlStyle()}
            hoverStyle={{ backgroundColor: C.cardRaised }}
            focusStyle={controlFocusStyle()}
          >
            <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Edit in composer')}</Text>
          </Button>
        </If>
        <If when={props.message.retryable}>
          <Button
            accessibilityLabel={tr('Retry message')}
            onPress={inputAction(session.retrySend, props.message.id)}
            disabled={!session.connected() || props.message.busy}
            style={controlStyle()}
            hoverStyle={{ backgroundColor: C.cardRaised }}
            focusStyle={controlFocusStyle()}
          >
            <Text style={{ ...captionTextStyle, color: C.accentText }}>{tr('Retry')}</Text>
          </Button>
        </If>
        <If when={props.message.state === 'unknown'}>
          <Button
            accessibilityLabel={tr('Check message status')}
            onPress={inputAction(session.checkSend, props.message.id)}
            disabled={!session.connected() || props.message.busy}
            style={controlStyle()}
            hoverStyle={{ backgroundColor: C.cardRaised }}
            focusStyle={controlFocusStyle()}
          >
            <Text style={{ ...captionTextStyle, color: C.accentText }}>{tr('Check status')}</Text>
          </Button>
        </If>
        <If when={!props.message.busy}>
          <Button
            accessibilityLabel={tr('Dismiss message status')}
            tooltip={textTooltip(() => tr('Dismiss message status'))}
            onPress={inputAction(session.dismissSend, props.message.id)}
            style={{
              width: 32,
              height: 32,
              alignItems: 'center',
              justifyContent: 'center',
              borderRadius: 16,
            }}
            hoverStyle={{ backgroundColor: C.cardRaised }}
            focusStyle={controlFocusStyle()}
          >
            <Icon name="close" color={C.muted} />
          </Button>
        </If>
      </View>
    </View>
  );
}
