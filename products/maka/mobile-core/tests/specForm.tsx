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

import { mount, signal, View } from 'nsh';
import { createSpecSessions } from '../app/spec/SpecView';
import { ReplyMarkdown } from '../app/screens/chats/ChatQuotes';
import { installTheme } from '../app/theme/tokens';
import { ActionButton } from '../app/ui/ActionButton';

const stream = [
  '{"op":"add","path":"/root","value":"card"}',
  '{"op":"add","path":"/state/status","value":"Pending"}',
  '{"op":"add","path":"/elements/card","value":{"type":"Card","children":["status","accept","extra"]}}',
  '{"op":"add","path":"/elements/status","value":{"type":"Text","props":{"text":{"$state":"/status"}}}}',
  '{"op":"add","path":"/elements/accept","value":{"type":"Button","props":{"label":"Accept"},"on":{"press":{"action":"setState","params":{"statePath":"/status","value":"Accepted"}}}}}',
  '{"op":"add","path":"/elements/extra","value":{"type":"Text","props":{"text":"New field"}}}',
];
installTheme();
mount(() => {
  const stage = signal(0);
  const sessions = createSpecSessions();
  const body = () =>
    'Review\n\n~~~spec\n' +
    stream.slice(0, stage() === 0 ? -1 : undefined).join('\n') +
    (stage() >= 2 ? '\n~~~\n\nEnd of reply' : '');
  const onLink = () => {
    throw new Error('Unexpected link');
  };
  const live = () => {
    const first = { key: 'A', text: body() };
    const next = { key: 'B', text: body() };
    return stage() === 2 ? [first, next] : stage() === 3 ? [next] : [first];
  };
  return (
    <View>
      <ActionButton
        title={['Append', 'Finish', 'Commit first', 'History', 'Other message', 'Back'][stage()]!}
        onPress={() => stage.set(stage() === 5 ? 4 : stage() + 1)}
      />
      <If
        when={stage() < 4}
        else={
          <ReplyMarkdown
            sessions={sessions}
            part={stage() === 5 ? 'B' : 'A'}
            body={body() + '\n\n~~~spec\ninvalid\n~~~'}
            onLink={onLink}
          />
        }
      >
        <ReplyMarkdown
          sessions={sessions}
          part={live()}
          body={live()
            .map((part) => part.text)
            .join('\n\n')}
          options={{ streaming: stage() < 2 }}
          onLink={onLink}
        />
      </If>
    </View>
  );
});
