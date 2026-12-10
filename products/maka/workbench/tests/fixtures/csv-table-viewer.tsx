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

import type { CapturedFile } from 'maka/host';
import { mount, signal, Text, View } from 'nsh';
import { formatMessage } from '../../../../../packages/plugin-sdk/src/index.js';
import { createCurrentFile, CurrentFile, type CurrentFileModel } from '../../app/CurrentFile';
import type { Host } from '../../app/host';
import { registerWorkbenchLocaleRuntime } from '../../app/locale';
import { createStringLineSource } from '../../app/viewers/csvParser';
import type { WorkspaceFileAnchor } from '../../app/workspaceFileState';
import en from '../../locales/en.json' with { type: 'json' };

const messages = en as Record<string, string>;
registerWorkbenchLocaleRuntime((locale, key, values) =>
  formatMessage(messages[key] ?? key, locale, values),
);

function makeCapturedFile(text: string): CapturedFile {
  const source = createStringLineSource(text);
  return {
    length: source.length,
    at: (index: number) => ({
      offset: 0,
      line: index + 1,
      text: source.at(index).text,
    }),
    originalText: () => text,
    metadata: () => ({ kind: 'text', version: '1', digest: 'sha256:test', bytes: text.length }),
  } as unknown as CapturedFile;
}

function makeCsvModel(title: string, initialText: string, initialAnchor?: WorkspaceFileAnchor) {
  const version = signal(1);
  const state = signal<ReturnType<CurrentFileModel['state']>>({
    kind: 'text',
    bytes: initialText.length,
    rows: makeCapturedFile(initialText),
    digest: 'sha256:v1',
    version: '1',
  });
  const target = {
    sessionId: 'session-csv',
    path: { bytesBase64: 'c2FsZXMuY3N2' },
    parent: null,
    title,
    anchor: initialAnchor,
  };
  const host = {
    localFolderPicker: false,
  } as unknown as Host;
  const base = createCurrentFile(host, target);
  const model: CurrentFileModel = {
    ...base,
    state,
  };
  const reload = (nextText: string) => {
    const nextVersion = version() + 1;
    version.set(nextVersion);
    state.set({
      kind: 'text',
      bytes: nextText.length,
      rows: makeCapturedFile(nextText),
      digest: `sha256:v${nextVersion}`,
      version: String(nextVersion),
    });
  };
  return { model, reload };
}

const wideHeader = Array.from({ length: 205 }, (_, i) => `C${i + 1}`).join(',');
const wideRow = Array.from({ length: 205 }, (_, i) => String(i + 1)).join(',');

mount(() => {
  const scenario = signal<'csv' | 'anchored' | 'empty' | 'wide'>('csv');
  let reloadCount = 0;

  const csvFixture = makeCsvModel('sales.csv', 'Region,Revenue\nAPAC,1250\nEU,980\n');
  const anchoredFixture = makeCsvModel('anchored.csv', 'Region,Revenue\nAPAC,1250\nEU,980\n', {
    line: 1,
  });
  const emptyFixture = makeCsvModel('empty.csv', '');
  const wideFixture = makeCsvModel('wide.csv', `${wideHeader}\n${wideRow}\n`);

  return (
    <View style={{ flex: 1, padding: 8, gap: 6 }}>
      <View style={{ flexDirection: 'row', gap: 6 }}>
        <View
          role="button"
          accessibilityLabel="Reload CSV"
          onPress={() => {
            reloadCount += 1;
            if (reloadCount === 1) {
              csvFixture.reload('Region,Revenue\nNORDICS,1800\nEU,980\n');
            } else {
              csvFixture.reload('Region,Revenue\nEMEA,2400\nLATAM,3100\n');
            }
          }}
        >
          <Text>Reload CSV</Text>
        </View>
        <View
          role="button"
          accessibilityLabel="Open Anchored CSV"
          onPress={() => scenario.set('anchored')}
        >
          <Text>Open Anchored CSV</Text>
        </View>
        <View
          role="button"
          accessibilityLabel="Open Empty CSV"
          onPress={() => scenario.set('empty')}
        >
          <Text>Open Empty CSV</Text>
        </View>
        <View role="button" accessibilityLabel="Open Wide CSV" onPress={() => scenario.set('wide')}>
          <Text>Open Wide CSV</Text>
        </View>
      </View>

      <If when={scenario() === 'csv'}>
        <CurrentFile model={csvFixture.model} openImageViewer={() => {}} />
      </If>
      <If when={scenario() === 'anchored'}>
        <CurrentFile model={anchoredFixture.model} openImageViewer={() => {}} />
      </If>
      <If when={scenario() === 'empty'}>
        <CurrentFile model={emptyFixture.model} openImageViewer={() => {}} />
      </If>
      <If when={scenario() === 'wide'}>
        <CurrentFile model={wideFixture.model} openImageViewer={() => {}} />
      </If>
    </View>
  );
});
