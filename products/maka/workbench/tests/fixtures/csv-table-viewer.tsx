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

import { createHash } from 'crypto';
import type { CapturedFile } from 'maka/host';
import { cleanup, mount, signal, Text, View } from 'nsh';
import { formatMessage } from '../../../../../packages/plugin-sdk/src/index.js';
import { createCurrentFile, CurrentFile } from '../../app/CurrentFile';
import type { Host } from '../../app/host';
import { registerWorkbenchLocaleRuntime } from '../../app/locale';
import { createResources } from '../../app/stage/resources';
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
    onSave?(): void;
    bytesOverride?: number;
    captured?: CapturedFile;
    external?: 'available' | 'probeFailed' | 'swapped';
  },
) {
  let version = 1;
  let notify: ((event: { kind: 'changed' } | null) => void) | undefined;
  let release: (() => void) | undefined;
  const checks = signal(0);
  const digest = (data: string) => 'sha256:' + createHash('sha256').update(data).digest('hex');
  const range = () => digest('range-' + version);
  let content = digest(initialText);
  const fileVersion = () =>
    digest((opts?.external === 'swapped' ? digest('other') : range()) + content);
  let rows = opts?.captured ?? makeCapturedFile(initialText);
  let bytes = opts?.bytesOverride ?? initialText.length;
  const overwrite = (text: string) => {
    content = digest(text);
    rows = makeCapturedFile(text);
    bytes = text.length;
  };
  const target = {
    sessionId: 'session-csv',
    path: opts?.external ? { absolute: '/tmp/private/' + title } : { bytesBase64: 'c2FsZXMuY3N2' },
    parent: null,
    title,
    anchor: opts?.anchor,
    rawSource: opts?.rawSource,
  };
  const host = {
    localFolderPicker: false,
    session: (sessionId: string) => ({ sessionId, pendingTerminals: async () => [] }),
    async subscribe() {
      let ready = false;
      return {
        async next() {
          if (ready)
            return new Promise((resolve) => {
              notify = resolve;
            });
          ready = true;
          return { kind: 'ready' };
        },
        async close() {
          notify?.(null);
        },
      };
    },
    async query(_service: string, method: string, input: { expectedVersion?: string }) {
      if (method !== 'readFileRange') throw new Error(method);
      if (opts?.external === 'probeFailed') throw new Error('Range unavailable');
      checks.set(checks() + 1);
      const current = range();
      return !input.expectedVersion || input.expectedVersion === current
        ? { kind: 'ready', version: current }
        : { kind: 'version_mismatch', currentVersion: current };
    },
    async saveFile(input: { expectedVersion: string }, text: string) {
      if (title === 'closing.csv')
        await new Promise<void>((resolve) => {
          release = resolve;
        });
      const conflict = input.expectedVersion !== fileVersion();
      if (!conflict) {
        version += 1;
        overwrite(text);
        opts?.onSave?.();
      }
      const value = conflict ? { kind: 'conflict' } : { kind: 'saved', version: fileVersion() };
      const outcome = { kind: 'returned', result: { kind: 'success', value } };
      return { reply: { receipt: { kind: 'recorded', outcome } } };
    },
    async readFile(input: { expectedVersion?: string }) {
      return {
        async readFile() {
          if (input.expectedVersion && input.expectedVersion !== fileVersion())
            return { kind: 'changed' };
          return {
            kind: 'text',
            bytes,
            rows,
            digest: content,
            version: fileVersion(),
          };
        },
        async close() {},
      };
    },
  } as unknown as Host;
  const model = createCurrentFile(host, target);
  const reload = (nextText: string) => {
    version += 1;
    overwrite(nextText);
    model.refresh();
  };
  return {
    model,
    host,
    target,
    checks,
    hint: () => notify?.({ kind: 'changed' }),
    finish: () => release?.(),
    reload,
    overwrite,
    replace: () => {
      version += 1;
    },
  };
}

const wideHeader = Array.from({ length: 205 }, (_, i) => `C${i + 1}`).join(',');
const wideRow = Array.from({ length: 205 }, (_, i) => String(i + 1)).join(',');

mount(() => {
  const receipt = signal('idle');
  let reloadCount = 0;

  const csvFixture = makeCsvModel('sales.csv', 'Region,Revenue\nAPAC,1250\nEU,980\n');
  const closing = makeCsvModel('closing.csv', 'Region,Revenue\nAPAC,1250\n');
  const stage = createResources(closing.host, {
    sessions: () => [closing.target.sessionId],
    blocked: () => false,
    directory: () => '/tmp',
    report: (reason) => {
      throw reason;
    },
  });
  const anchoredFixture = makeCsvModel('anchored.csv', 'Region,Revenue\nAPAC,1250\nEU,980\n', {
    anchor: { line: 1 },
  });
  const rawFixture = makeCsvModel('raw.csv', 'Region,Revenue\r\nAPAC,1250\nEU,980\r\n', {
    rawSource: true,
    onSave: () => receipt.set('Saved raw CSV'),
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

  const tsvFixture = makeCsvModel(
    'amounts.tsv',
    'Name\tAmount\tAmount\n"two\nlines"\t001\t002\nshort\t003\n',
  );
  const fixtures = {
    csv: csvFixture,
    external: makeCsvModel('external.csv', 'Key,Value\nItem,10\n', { external: 'available' }),
    swapped: makeCsvModel('swapped.csv', 'Key,Value\nOther,10\n', { external: 'swapped' }),
    unverified: makeCsvModel('external.csv', 'Key,Value\nPreview,20\n', {
      external: 'probeFailed',
    }),
    anchored: anchoredFixture,
    raw: rawFixture,
    empty: emptyFixture,
    wide: wideFixture,
    oversize: oversizeFixture,
    paged: pagedFixture,
    tsv: tsvFixture,
  };
  const scenario = signal<keyof typeof fixtures>('csv');

  return (
    <View style={{ flex: 1, padding: 8, gap: 6 }}>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
        <View role="button" accessibilityLabel="Sibling" onPress={csvFixture.hint}>
          <Text>Sibling {csvFixture.checks()}</Text>
        </View>
        <View role="button" accessibilityLabel="Replace CSV" onPress={csvFixture.replace}>
          <Text>Replace CSV</Text>
        </View>
        <View
          role="button"
          accessibilityLabel="Overwrite"
          onPress={() => {
            if (scenario() === 'external') fixtures.external.overwrite('Key,Value\nItem,90\n');
            else csvFixture.overwrite('Region,Revenue\nAPAC,9250\nEU,980\n');
          }}
        >
          <Text>Overwrite</Text>
        </View>
        <View role="button" accessibilityLabel="Swap" onPress={() => scenario.set('swapped')}>
          <Text>Swap</Text>
        </View>
        <View
          role="button"
          accessibilityLabel="Open closing"
          onPress={() => stage.openFileRaw(closing.target)}
        >
          <Text>Open closing</Text>
        </View>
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
        <View
          role="button"
          accessibilityLabel="Open external"
          onPress={() => scenario.set('external')}
        >
          <Text>Open external</Text>
        </View>
        <View
          role="button"
          accessibilityLabel="Replace external"
          onPress={fixtures.external.replace}
        >
          <Text>Replace external</Text>
        </View>
        <View
          role="button"
          accessibilityLabel="Open unverified"
          onPress={() => scenario.set('unverified')}
        >
          <Text>Open unverified</Text>
        </View>
        <View role="button" accessibilityLabel="Open TSV" onPress={() => scenario.set('tsv')}>
          <Text>Open TSV</Text>
        </View>
        <View
          role="button"
          accessibilityLabel="Edit CSV"
          onPress={() => csvFixture.model.edit('Region,Revenue\nUnsaved,0007\nEU,980\n')}
        >
          <Text>Edit CSV</Text>
        </View>
      </View>
      <Text>{rawFixture.model.dirty() ? 'Modified raw CSV' : receipt()}</Text>
      <Each of={stage.shown() ? [] : [scenario()]} key={(name) => name}>
        {(name) => {
          const model = fixtures[name()].model;
          model.activate();
          cleanup(model.dispose);
          return (
            <CurrentFile
              model={model}
              openImageViewer={() => {}}
              onAsk={(quote) => {
                receipt.set([quote.label, quote.text].join(' / '));
                return true;
              }}
              selectionAsk={{
                mode: () => 'send',
                deliver(quote, text, mode) {
                  receipt.set([mode, text, ...quote.text.split('\n')].join(' / '));
                  return true;
                },
              }}
            />
          );
        }}
      </Each>
      <Each of={stage.tabs()} key={(tab) => tab.instance}>
        {(entry) => {
          const tab = entry();
          if (tab.kind !== 'file') return null;
          return (
            <View style={{ flex: 1 }}>
              <View
                role="button"
                accessibilityLabel="Modify"
                onPress={() => tab.model.edit('Region,Revenue\nEdited,10\n')}
              >
                <Text>Modify</Text>
              </View>
              <View
                role="button"
                accessibilityLabel="Close"
                onPress={() => void stage.closeTab(tab)}
              >
                <Text>Close</Text>
              </View>
              <If when={tab.model.saving()}>
                <View role="button" accessibilityLabel="Finish" onPress={closing.finish}>
                  <Text>Finish</Text>
                </View>
              </If>
              <CurrentFile
                model={tab.model}
                openImageViewer={() => {}}
                selectionAsk={{ mode: () => 'send', deliver: () => true }}
              />
            </View>
          );
        }}
      </Each>
    </View>
  );
});
