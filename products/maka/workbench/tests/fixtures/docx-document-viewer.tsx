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

import { mount, signal, Text, View } from 'nsh';
import { CurrentFile, createCurrentFile } from '../../app/CurrentFile';
import type { Host } from '../../app/host';
import { parentPathOf } from '../../app/reviewState';
import { bytesToBase64 } from '../../app/viewers/pdfTransport';
import type { DocxPreviewOutput } from '../../app/viewers/DocxDocumentView';

type ScenarioKey =
  | 'contract'
  | 'rich'
  | 'truncated'
  | 'empty'
  | 'encrypted'
  | 'corrupt'
  | 'too_large';

const versionHash = (n: number) => `sha256:${String(n).padStart(64, 'a')}`;

function makeDocxModel(
  title: string,
  responder: () => DocxPreviewOutput,
  options?: { withOpenDefault?: boolean; workspace?: boolean },
) {
  let notify: ((change: { kind: 'changed' } | null) => void) | undefined;
  let hold = false;
  let release: (() => void) | undefined;
  const waiting = signal(false);
  const hints = signal(0);
  const host = {
    localFolderPicker: Boolean(options?.withOpenDefault),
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
    async query(_endpoint: string, method: string) {
      if (method === 'readDocxPreview') {
        const preview = responder();
        if (options?.workspace && hold) {
          await new Promise<void>((resolve) => {
            release = resolve;
            waiting.set(true);
          });
        }
        return preview;
      }
      if (method === 'readFileRange') {
        hints.set(hints() + 1);
        return { kind: 'ready', version: versionHash(0) };
      }
      throw new Error(`unexpected query ${method}`);
    },
    async openWorkspaceFile() {},
    async revealWorkspaceFile() {},
  } as unknown as Host;

  const path = options?.workspace
    ? { bytesBase64: bytesToBase64(new TextEncoder().encode(title)) }
    : { absolute: `/tmp/${title}` };
  const target = {
    sessionId: 'session-docx',
    path,
    parent: path.bytesBase64 ? parentPathOf(path) : null,
    title,
  };
  const model = createCurrentFile(host, target);
  model.activate();
  return {
    model,
    waiting,
    hints,
    hold: () => {
      hold = true;
    },
    hint: () => notify?.({ kind: 'changed' }),
    finish: () => {
      hold = false;
      waiting.set(false);
      release?.();
    },
  };
}

mount(() => {
  const scenario = signal<ScenarioKey>('rich');
  let richRev = 1;

  const receipt = signal('Idle');
  const room = signal(false);
  const reject = signal(false);
  let long = false;
  let version = 1;
  const contractPreview = (): DocxPreviewOutput => ({
    kind: 'ready',
    version: versionHash(version),
    rangeVersion: versionHash(0),
    bytes: 1024,
    title: long ? undefined : 'Service agreement',
    paragraphCount: long ? 200 : 5,
    wordCount: long ? 2000 : 19,
    truncated: false,
    markdown: long
      ? Array.from(
          { length: 200 },
          (_, i) =>
            'Pay the full amount within thirty days under contract ' + String(i).padStart(3, '0'),
        ).join('\n\n')
      : [
          'First term: **30 days**.',
          version === 1 ? 'Second term: **30 days**.' : 'Second term: **60 days**.',
          'See [clause 3](https://example.com/3).',
          '| Party | Amount |\n| --- | --- |\n| Vendor | 250 |',
          'End of contract.',
        ].join('\n\n'),
  });
  const contract = makeDocxModel('Agreement.docx', contractPreview, { withOpenDefault: true });
  const workspace = makeDocxModel(' Q1/Agreement.docx', contractPreview, { workspace: true });
  const inWorkspace = signal(false);

  const richFixture = makeDocxModel(
    'architecture.docx',
    () =>
      richRev === 1
        ? {
            kind: 'ready',
            version: versionHash(1),
            rangeVersion: versionHash(0),
            bytes: 18432,
            title: 'Q4 Architecture Plan',
            author: 'Ada Lovelace',
            paragraphCount: 6,
            wordCount: 42,
            truncated: false,
            markdown: [
              '# Q4 Architecture Plan',
              '',
              'Native Word rendering with **bold**, *italic*, $100 to $200, <img src="https://evil/p.png">, and [Maka Docs](https://example.com/docs).',
              '',
              '- Desktop GPU',
              '- Terminal TUI',
              '',
              '| Component | Status |',
              '| --- | --- |',
              '| OOXML Parser | Ready |',
              '| Stage Preview | Verified |',
            ].join('\n'),
          }
        : {
            kind: 'ready',
            version: versionHash(2),
            rangeVersion: versionHash(0),
            bytes: 19200,
            title: 'Q4 Architecture Plan',
            author: 'Ada Lovelace',
            paragraphCount: 7,
            wordCount: 55,
            truncated: false,
            markdown: ['# Q4 Architecture Plan', '', 'Updated after external edit in Word.'].join(
              '\n',
            ),
          },
    { withOpenDefault: true },
  );

  const truncatedFixture = makeDocxModel(
    'massive.docx',
    () => ({
      kind: 'ready',
      version: versionHash(3),
      rangeVersion: versionHash(0),
      bytes: 1048576,
      title: 'Annual Report',
      author: 'Grace Hopper',
      paragraphCount: 420,
      wordCount: 52000,
      truncated: true,
      markdown: '# Annual Report\n\nExecutive summary excerpt.',
    }),
    { withOpenDefault: true },
  );

  const emptyFixture = makeDocxModel('blank.docx', () => ({
    kind: 'ready',
    version: versionHash(4),
    rangeVersion: versionHash(0),
    bytes: 4096,
    paragraphCount: 0,
    wordCount: 0,
    truncated: false,
    markdown: '',
  }));

  const encryptedFixture = makeDocxModel(
    'locked.docx',
    () => ({
      kind: 'encrypted',
      bytes: 8192,
    }),
    { withOpenDefault: true },
  );

  const corruptFixture = makeDocxModel(
    'broken.docx',
    () => ({
      kind: 'invalid',
      bytes: 1024,
      reason: 'corrupt_archive',
    }),
    { withOpenDefault: true },
  );

  const tooLargeFixture = makeDocxModel(
    'bomb.docx',
    () => ({
      kind: 'invalid',
      bytes: 999999,
      reason: 'xml_too_large',
    }),
    { withOpenDefault: true },
  );

  return (
    <View style={{ flex: 1, padding: 8, gap: 6 }}>
      <View style={{ flexDirection: 'row', gap: 8 }}>
        <View role="button" onPress={() => scenario.set('contract')}>
          <Text>Open contract</Text>
        </View>
        <If when={scenario() !== 'contract'}>
          <View
            role="button"
            onPress={() => {
              inWorkspace.set(true);
              scenario.set('contract');
            }}
          >
            <Text>Workspace contract</Text>
          </View>
          <View
            role="button"
            onPress={() => {
              long = true;
              contract.model.refresh();
              scenario.set('contract');
            }}
          >
            <Text>Long contract</Text>
          </View>
        </If>
        <If when={scenario() === 'contract'}>
          <View role="button" onPress={() => room.set(!room())}>
            <Text>Room</Text>
          </View>
          <View role="button" onPress={() => reject.set(!reject())}>
            <Text>Reject</Text>
          </View>
          <View
            role="button"
            onPress={() => {
              version += 1;
              if (inWorkspace()) workspace.hint();
            }}
          >
            <Text>Replace file</Text>
          </View>
          <If when={inWorkspace()}>
            <View role="button" onPress={workspace.hint}>
              <Text>Hint</Text>
            </View>
            <View role="button" onPress={workspace.hold}>
              <Text>Hold</Text>
            </View>
            <If when={workspace.waiting()}>
              <View role="button" onPress={workspace.finish}>
                <Text>Release</Text>
              </View>
            </If>
            <Text>{'Hints ' + workspace.hints()}</Text>
          </If>
          <Text>{receipt()}</Text>
        </If>
      </View>
      <If when={scenario() !== 'contract'}>
        <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
          <View
            role="button"
            accessibilityLabel="Reload DOCX"
            onPress={() => {
              richRev += 1;
              richFixture.model.refresh();
            }}
          >
            <Text>Reload DOCX</Text>
          </View>
          <View
            role="button"
            accessibilityLabel="Open Truncated DOCX"
            onPress={() => scenario.set('truncated')}
          >
            <Text>Open Truncated DOCX</Text>
          </View>
          <View
            role="button"
            accessibilityLabel="Open Empty DOCX"
            onPress={() => scenario.set('empty')}
          >
            <Text>Open Empty DOCX</Text>
          </View>
          <View
            role="button"
            accessibilityLabel="Open Encrypted DOCX"
            onPress={() => scenario.set('encrypted')}
          >
            <Text>Open Encrypted DOCX</Text>
          </View>
          <View
            role="button"
            accessibilityLabel="Open Corrupt DOCX"
            onPress={() => scenario.set('corrupt')}
          >
            <Text>Open Corrupt DOCX</Text>
          </View>
          <View
            role="button"
            accessibilityLabel="Open Oversize XML DOCX"
            onPress={() => scenario.set('too_large')}
          >
            <Text>Open Oversize XML DOCX</Text>
          </View>
        </View>
      </If>
      <If when={scenario() === 'contract'}>
        <CurrentFile
          model={inWorkspace() ? workspace.model : contract.model}
          openImageViewer={() => {}}
          onAsk={(quote) => {
            receipt.set('File ' + quote.text);
            return true;
          }}
          selectionAsk={{
            mode: () => (room() ? 'roomDraft' : 'send'),
            deliver(quote, text, action) {
              if (reject()) return false;
              receipt.set([action, text, quote.label, quote.text].join(' / '));
              return true;
            },
          }}
        />
      </If>
      <If when={scenario() === 'rich'}>
        <CurrentFile model={richFixture.model} openImageViewer={() => {}} />
      </If>
      <If when={scenario() === 'truncated'}>
        <CurrentFile model={truncatedFixture.model} openImageViewer={() => {}} />
      </If>
      <If when={scenario() === 'empty'}>
        <CurrentFile model={emptyFixture.model} openImageViewer={() => {}} />
      </If>
      <If when={scenario() === 'encrypted'}>
        <CurrentFile model={encryptedFixture.model} openImageViewer={() => {}} />
      </If>
      <If when={scenario() === 'corrupt'}>
        <CurrentFile model={corruptFixture.model} openImageViewer={() => {}} />
      </If>
      <If when={scenario() === 'too_large'}>
        <CurrentFile model={tooLargeFixture.model} openImageViewer={() => {}} />
      </If>
    </View>
  );
});
