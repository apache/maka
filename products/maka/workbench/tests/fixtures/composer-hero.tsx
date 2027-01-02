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

import { Text, View, cleanup, keymap, mount, signal, windowSize } from 'nsh';
import type { ComposerViewInput } from '../../../../../packages/plugin-sdk/src/composer-view';
import { Composer } from '../../../../../plugins/agent/composer/ui/Composer';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

const compact = () => windowSize().height < 480;

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const needsConnection = signal(false);
  const chromeInset = signal(false);
  const settingsCalls = signal(0);
  const helpCalls = signal(0);
  const draft = signal('');

  const backend = {
    kind: 'model',
    connectionId: 'fixture',
    modelId: 'fixture',
    thinkingLevel: null,
  } as const;
  const unused = () => {
    throw new Error('Unexpected pending composer action');
  };
  const pending: NonNullable<ReturnType<NonNullable<ComposerViewInput['pending']>>> = {
    id: 'pending',
    workspace: () => '/fixture',
    backend: () => backend,
    modelDetails: () => ({
      kind: 'ready',
      choice: { selection: backend, sourceName: 'Fixture', label: 'Fixture', thinkingLevels: [] },
    }),
    permissions: {
      id: 'pending',
      access: () => null,
      requestPermissions: () => null,
      pending: () => false,
      selectAccess: unused,
      selectRequests: unused,
      host: () => ({}),
      selectHost: unused,
    },
    draft,
    changeDraft: (text: string) => draft.set(text),
    confirmation: () => 'fixture',
    sending: () => false,
    ready: () => true,
    files: () => [],
    picking: () => false,
    intake: unused,
    reportError: unused,
    removeFile: unused,
    openPicker: unused,
    submit: unused,
    completion: {
      files: null,
      sessions: async () => [],
      pathLabel: unused,
      skills: async () => ({ skills: [] }),
    },
  };

  cleanup(
    keymap.bind(
      {
        f2: () => needsConnection.set(!needsConnection()),
        f3: () => chromeInset.set(!chromeInset()),
      },
      { when: 'always' },
    ),
  );

  return (
    <View style={{ flex: 1, minHeight: 0 }}>
      <View
        style={{
          height: chromeInset() ? 74 : undefined,
          flexShrink: 0,
        }}
      >
        <Text>{`settings:${settingsCalls()}`}</Text>
        <Text>{`help:${helpCalls()}`}</Text>
        <Text>{`compact:${compact() ? 'yes' : 'no'}:chrome:${chromeInset() ? 'on' : 'off'}`}</Text>
      </View>
      <Composer
        active={() => true}
        session={() => null}
        pending={() => pending}
        stopAction={() => () => {}}
        needsConnection={needsConnection}
        attach={() => {}}
        commands={() => [
          {
            id: 'help',
            trigger: 'help',
            title: 'Show help',
            run: () => helpCalls.set(helpCalls() + 1),
          },
        ]}
        models={<View />}
        settings={() => settingsCalls.set(settingsCalls() + 1)}
        chooseWorkspace={() => {}}
      />
    </View>
  );
}

mount(() => <Fixture />);
