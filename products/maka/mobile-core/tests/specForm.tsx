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
import { bakaRows } from '../app/screens/chats/bakaTranscript';
import { installTheme } from '../app/theme/tokens';
import { ActionButton } from '../app/ui/ActionButton';

const stream = [
  '{"op":"add","path":"/root","value":"card"}',
  '{"op":"add","path":"/state/status","value":"Pending"}',
  '{"op":"add","path":"/elements/card","value":{"type":"Card","children":["status","accept","note","extra"]}}',
  '{"op":"add","path":"/elements/status","value":{"type":"Text","props":{"text":{"$state":"/status"}}}}',
  '{"op":"add","path":"/elements/accept","value":{"type":"Button","props":{"label":"Accept"},"on":{"press":{"action":"setState","params":{"statePath":"/status","value":"Accepted"}}}}}',
  '{"op":"add","path":"/elements/note","value":{"type":"TextInput","props":{"placeholder":"Local note"}}}',
  '{"op":"add","path":"/elements/extra","value":{"type":"Text","props":{"text":"New field"}}}',
];
installTheme();
mount(() => {
  const stage = signal(0);
  const sessions = createSpecSessions();
  const prefix = '早些时候\n\n';
  const offset = Buffer.byteLength(prefix);
  const publications = (generation: number) =>
    bakaRows(
      generation,
      [1, 2].map((sequence) => ({
        sequence,
        at: sequence,
        turnId: 'same',
        text: '~~~spec\n' + stream.join('\n') + '\n~~~',
      })),
    ).get('same')!;
  const published = publications(7);
  const reconnected = publications(8);
  const publication = () => (stage() === 10 ? reconnected[0]! : published[stage() - 8]!);
  const body = () =>
    '- Review\n\n  ~~~spec\n  ' +
    stream.slice(0, stage() === 0 ? -1 : undefined).join('\n  ') +
    (stage() >= 2
      ? '\n  ~~~\n\nEnd of reply\n\n' +
        published[0]!.text +
        '\n\n~~~spec\ninvalid\n~~~\n\n' +
        published[0]!.text.replace(/^/gm, '> ')
      : '');
  const onLink = () => {
    throw new Error('Unexpected link');
  };
  const live = () => {
    const first = { key: 'A', offset, text: body() };
    const next = { key: 'B', offset, text: body() };
    return stage() === 2 ? [first, next] : stage() === 3 ? [next] : [first];
  };
  return (
    <View>
      <ActionButton
        title={
          [
            'Append',
            'Finish',
            'Commit first',
            'History',
            'Other message',
            'Back',
            'Load earlier',
            'Baka first',
            'Baka second',
            'Baka back',
            'Baka second',
          ][stage()]!
        }
        onPress={() => stage.set(stage() === 10 ? 9 : stage() + 1)}
      />
      <If
        when={stage() < 4}
        else={
          <If
            when={stage() >= 8}
            else={
              <ReplyMarkdown
                sessions={sessions}
                part={stage() === 5 ? 'B' : 'A'}
                sourceOffset={stage() === 7 ? 0 : offset}
                body={(stage() === 7 ? prefix : '') + body()}
                onLink={onLink}
              />
            }
          >
            <ReplyMarkdown
              sessions={sessions}
              part={publication().part}
              body={publication().text}
              onLink={onLink}
            />
          </If>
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
