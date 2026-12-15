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

function makeSyntheticLargeCapturedFile(rowCount: number): { file: CapturedFile; bytes: number } {
  const header = 'id,region,account,owner,category,amount,margin,status\n';
  const lines: string[] = new Array(rowCount + 1);
  lines[0] = header;
  let bytes = header.length;
  for (let r = 1; r <= rowCount; r++) {
    const line = `${r},APAC,acct_${r},owner_${r % 50},enterprise,${(r * 13) % 9999},${(r % 40) + 10}%,active\n`;
    lines[r] = line;
    bytes += line.length;
  }
  const file = {
    length: lines.length,
    at(index: number) {
      return {
        offset: 0,
        line: index + 1,
        text: lines[index] ?? '',
      };
    },
    originalText: () => lines.join(''),
    metadata: () => ({ kind: 'text', version: '1', digest: 'sha256:large', bytes }),
  } as unknown as CapturedFile;
  return { file, bytes };
}

function makeCsvModel(
  title: string,
  initialText: string,
  opts?: {
    anchor?: WorkspaceFileAnchor;
    rawSource?: boolean;
    bytesOverride?: number;
    captured?: CapturedFile;
  },
) {
  const version = signal(1);
  const initialRows = opts?.captured ?? makeCapturedFile(initialText);
  const initialBytes = opts?.bytesOverride ?? initialText.length;
  const state = signal<ReturnType<CurrentFileModel['state']>>({
    kind: 'text',
    bytes: initialBytes,
    rows: initialRows,
    digest: 'sha256:v1',
    version: '1',
  });
  const target = {
    sessionId: 'session-csv',
    path: { bytesBase64: 'c2FsZXMuY3N2' },
    parent: null,
    title,
    anchor: opts?.anchor,
    rawSource: opts?.rawSource,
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
  const scenario = signal<'csv' | 'anchored' | 'raw' | 'empty' | 'wide' | 'oversize' | 'paged'>(
    'csv',
  );
  let reloadCount = 0;

  const csvFixture = makeCsvModel('sales.csv', 'Region,Revenue\nAPAC,1250\nEU,980\n');
  const anchoredFixture = makeCsvModel('anchored.csv', 'Region,Revenue\nAPAC,1250\nEU,980\n', {
    anchor: { line: 1 },
  });
  const rawFixture = makeCsvModel('raw.csv', 'Region,Revenue\nAPAC,1250\nEU,980\n', {
    rawSource: true,
  });
  const emptyFixture = makeCsvModel('empty.csv', '');
  const wideFixture = makeCsvModel('wide.csv', `${wideHeader}\n${wideRow}\n`);
  const oversizeFixture = makeCsvModel('huge.csv', 'Region,Revenue\nBIG,9999\n', {
    bytesOverride: 3 * 1024 * 1024,
  });
  const pagedData = makeSyntheticLargeCapturedFile(20_000);
  const pagedFixture = makeCsvModel('paged.csv', '', {
    captured: pagedData.file,
    bytesOverride: pagedData.bytes,
  });

  return (
    <View style={{ flex: 1, padding: 8, gap: 6 }}>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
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
        <View role="button" accessibilityLabel="Open Raw CSV" onPress={() => scenario.set('raw')}>
          <Text>Open Raw CSV</Text>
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
        <View
          role="button"
          accessibilityLabel="Open Oversize CSV"
          onPress={() => scenario.set('oversize')}
        >
          <Text>Open Oversize CSV</Text>
        </View>
        <View
          role="button"
          accessibilityLabel="Open Paged CSV"
          onPress={() => scenario.set('paged')}
        >
          <Text>Open Paged CSV</Text>
        </View>
      </View>

      <If when={scenario() === 'csv'}>
        <CurrentFile model={csvFixture.model} openImageViewer={() => {}} />
      </If>
      <If when={scenario() === 'anchored'}>
        <CurrentFile model={anchoredFixture.model} openImageViewer={() => {}} />
      </If>
      <If when={scenario() === 'raw'}>
        <CurrentFile model={rawFixture.model} openImageViewer={() => {}} />
      </If>
      <If when={scenario() === 'empty'}>
        <CurrentFile model={emptyFixture.model} openImageViewer={() => {}} />
      </If>
      <If when={scenario() === 'wide'}>
        <CurrentFile model={wideFixture.model} openImageViewer={() => {}} />
      </If>
      <If when={scenario() === 'oversize'}>
        <CurrentFile model={oversizeFixture.model} openImageViewer={() => {}} />
      </If>
      <If when={scenario() === 'paged'}>
        <CurrentFile model={pagedFixture.model} openImageViewer={() => {}} />
      </If>
    </View>
  );
});
