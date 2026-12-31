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

import { signal, Text, View } from 'nsh';
import { BakaChoiceCard } from '../BakaChoiceCard';
import { BakaHandoffCard, type BakaReply } from '../BakaReply';
import { useHost, type Output } from '../host';
import { tr } from '../locale';
import { SpecView } from '../SpecView';
import { ArtifactAttachments } from '../Attachments';
import { FONT_SIZES, useResolvedTheme } from '@maka-agent/ui';
import { type Shown } from './FloatingOverlayController';
import { watchFloating } from './watchFloating';

type Target = Shown['target'];
type Publication = Exclude<Target, { kind: 'session' }>;
type Message = Output<'agent', 'watchBakaOutbox'>['messages'][number];

export function FloatingOutbox(
  props: { target: Publication; engage(): void } & Pick<
    Parameters<typeof BakaReply>[0],
    'previewImage' | 'openAttachment' | 'editNote' | 'onSubmitChoice' | 'onDismissChoice'
  >,
) {
  const host = useHost();
  const { sessionId, sequence, kind } = props.target;
  const message = signal<Message | null | undefined>(undefined);
  watchFloating(
    host.subscribe('agent', 'watchBakaOutbox', { sessionId, after: sequence - 1, limit: 1 }),
    (page) => message.set(page.messages[0]?.sequence === sequence ? page.messages[0] : null),
    () => message.set(null),
  );
  const theme = () => useResolvedTheme();
  const text = () => message()?.text ?? '';
  return (
    <View style={{ gap: 12 }}>
      <If when={!message()}>
        <Text style={{ color: theme().surfaces.floating.foregrounds.text }}>
          {message() === undefined ? tr('Loading…') : tr('Unavailable')}
        </Text>
      </If>
      <If when={message() && kind === 'stage'}>
        <SpecView
          source={() => text().match(/^```spec[ \t]*\r?\n([\s\S]*?)^```[ \t]*$/m)?.[1] ?? text()}
          sessionId={sessionId}
        />
      </If>
      <If when={message() && kind === 'message'}>
        <If when={text()}>
          <Text
            style={{
              fontSize: FONT_SIZES.body,
              lineHeight: theme().terminal ? 16 : 24,
              color: theme().surfaces.floating.foregrounds.text,
            }}
          >
            {text()}
          </Text>
        </If>
        <If when={message()?.attachments?.length}>
          <ArtifactAttachments
            sessionId={sessionId}
            attachments={message()!.attachments!}
            preview={props.previewImage}
            openAttachment={props.openAttachment}
            userScroll={props.engage}
          />
        </If>
        <If when={message()?.choices}>
          <BakaChoiceCard
            floating
            compact
            sessionId={sessionId}
            sequence={sequence}
            choices={() => message()!.choices!}
            editNote={props.editNote}
            onSubmit={props.onSubmitChoice}
            onDismiss={props.onDismissChoice}
          />
        </If>
        <If when={message()?.handoff}>
          <BakaHandoffCard handoff={message()!.handoff!} />
        </If>
      </If>
    </View>
  );
}
