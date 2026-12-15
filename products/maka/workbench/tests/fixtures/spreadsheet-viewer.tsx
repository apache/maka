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

import { mount, signal, Text, View, type JSX } from 'nsh';
import type { ComposerSession } from '../../../../../packages/plugin-sdk/src/composer-view.js';
import { formatMessage, type QuoteRef } from '../../../../../packages/plugin-sdk/src/index.js';
import { createCurrentFile, CurrentFile, type CurrentFileModel } from '../../app/CurrentFile';
import type { Host } from '../../app/host';
import { registerWorkbenchLocaleRuntime } from '../../app/locale';
import { StageFloatingComposer } from '../../app/StageFloatingComposer';
import type {
  SpreadsheetPageRequest,
  SpreadsheetPreviewOutput,
  SpreadsheetPreviewReady,
} from '../../app/viewers/SpreadsheetView';
import en from '../../locales/en.json' with { type: 'json' };

const messages = en as Record<string, string>;
registerWorkbenchLocaleRuntime((locale, key, values) =>
  formatMessage(messages[key] ?? key, locale, values),
);

function makeReady(
  partial: Partial<SpreadsheetPreviewReady> & Pick<SpreadsheetPreviewReady, 'activeSheet' | 'rows'>,
): SpreadsheetPreviewReady {
  const cols = partial.headers?.length ?? partial.rows[0]?.length ?? 0;
  return {
    kind: 'ready',
    version: 'sha256:' + 'a'.repeat(64),
    fileBytes: 4096,
    sheets: ['Sales', 'Summary', 'Empty'],
    totalSheets: 3,
    sheetsTruncated: false,
    activeSheetIndex: 0,
    headers: ['A', 'B', 'C'].slice(0, cols),
    rowOffset: 0,
    totalRows: partial.rows.length,
    totalCols: cols,
    rowsTruncated: false,
    colsTruncated: false,
    omittedRows: 0,
    omittedCols: 0,
    cellsTruncated: false,
    ...partial,
  };
}

function makeSpreadsheetModel(
  title: string,
  initial: ReturnType<CurrentFileModel['state']>,
  loader?: (req: SpreadsheetPageRequest) => Promise<SpreadsheetPreviewOutput>,
) {
  const state = signal<ReturnType<CurrentFileModel['state']>>(initial);
  const host = {
    localFolderPicker: true,
    openWorkspaceFile: async () => {},
    revealWorkspaceFile: async () => {},
  } as unknown as Host;
  const base = createCurrentFile(host, {
    sessionId: 'session-xlsx',
    path: { bytesBase64: 'cmVwb3J0Lnhsc3g=' },
    parent: null,
    title,
  });
  const model: CurrentFileModel = {
    ...base,
    state,
    openInDefaultApp: async () => {},
    loadSpreadsheetPage: loader,
  };
  return { model, state };
}

mount(() => {
  const openCount = signal(0);

  const pendingSlowResolvers: Array<() => void> = [];
  const multiSheets = ['Sales', 'Summary', 'Empty', 'SlowSheet'];
  const multiSheetData: Record<string, SpreadsheetPreviewReady> = {
    Sales: makeReady({
      sheets: multiSheets,
      totalSheets: multiSheets.length,
      activeSheet: 'Sales',
      activeSheetIndex: 0,
      headers: ['A', 'B', 'C'],
      rows: [
        ['Region', 'Revenue', 'Date'],
        ['APAC', '128500', '2026-01-15'],
        ['EMEA', '94200', '2026-01-16'],
      ],
    }),
    Summary: makeReady({
      sheets: multiSheets,
      totalSheets: multiSheets.length,
      activeSheet: 'Summary',
      activeSheetIndex: 1,
      headers: ['A', 'B'],
      rows: [
        ['Metric', 'Total'],
        ['Grand Total', '222700'],
      ],
    }),
    Empty: makeReady({
      sheets: multiSheets,
      totalSheets: multiSheets.length,
      activeSheet: 'Empty',
      activeSheetIndex: 2,
      headers: [],
      rows: [],
      totalRows: 0,
      totalCols: 0,
    }),
    SlowSheet: makeReady({
      sheets: multiSheets,
      totalSheets: multiSheets.length,
      activeSheet: 'SlowSheet',
      activeSheetIndex: 3,
      headers: ['A', 'B'],
      rows: [
        ['Status', 'Value'],
        ['SLOW_PAYLOAD', '999'],
      ],
    }),
  };

  const multi = makeSpreadsheetModel(
    'quarterly.xlsx',
    { kind: 'spreadsheet', preview: multiSheetData.Sales },
    (req) => {
      const sheet = req.sheet ?? 'Sales';
      if (sheet === 'SlowSheet') {
        return new Promise((resolve) => {
          pendingSlowResolvers.push(() => resolve(multiSheetData.SlowSheet));
        });
      }
      return Promise.resolve(multiSheetData[sheet] ?? multiSheetData.Sales);
    },
  );
  multi.model.openInDefaultApp = async () => {
    openCount.set(openCount() + 1);
  };

  const truncated = makeSpreadsheetModel(
    'huge.xlsx',
    {
      kind: 'spreadsheet',
      preview: makeReady({
        sheets: ['Data'],
        totalSheets: 1,
        activeSheet: 'Data',
        headers: ['A', 'B'],
        rows: Array.from({ length: 400 }, (_, i) => [`row_${i + 1}`, String((i + 1) * 10)]),
        rowOffset: 0,
        totalRows: 20_000,
        totalCols: 2,
        rowsTruncated: true,
        omittedRows: 500,
        cellsTruncated: true,
      }),
    },
    async (req) => {
      const start = req.rowOffset;
      const count = Math.min(req.rowLimit, 20_000 - start);
      return makeReady({
        sheets: ['Data'],
        totalSheets: 1,
        activeSheet: 'Data',
        headers: ['A', 'B'],
        rows: Array.from({ length: count }, (_, i) => [
          `row_${start + i + 1}`,
          String((start + i + 1) * 10),
        ]),
        rowOffset: start,
        totalRows: 20_000,
        totalCols: 2,
        rowsTruncated: true,
        omittedRows: 500,
        cellsTruncated: true,
      });
    },
  );

  // Simulates a 2,000-row wide sheet where backend 512 KiB JSON budget caps every page to 98 rows.
  const byteCappedPageLen = 98;
  const byteCappedTotal = 2_000;
  const makeByteCappedPage = (start: number) => {
    const count = Math.min(byteCappedPageLen, Math.max(0, byteCappedTotal - start));
    return makeReady({
      version: 'sha256:' + 'c'.repeat(64),
      sheets: ['WideData', 'DeletedLater'],
      totalSheets: 2,
      activeSheet: 'WideData',
      headers: ['A', 'B'],
      rows: Array.from({ length: count }, (_, i) => [
        `wide_${start + i + 1}`,
        `payload_${start + i + 1}`,
      ]),
      rowOffset: start,
      totalRows: byteCappedTotal,
      totalCols: 2,
    });
  };
  const refreshCount = signal(0);
  const byteCapped = makeSpreadsheetModel(
    'wide_budget.xlsx',
    { kind: 'spreadsheet', preview: makeByteCappedPage(0) },
    async (req) => {
      if (req.sheet === 'DeletedLater') {
        return { kind: 'absent' };
      }
      return makeByteCappedPage(req.rowOffset);
    },
  );
  byteCapped.model.refresh = () => {
    refreshCount.set(refreshCount() + 1);
  };

  const locked = makeSpreadsheetModel('secret.xlsx', {
    kind: 'spreadsheet_invalid',
    reason: 'password_protected',
    bytes: 8192,
  });

  const active = signal<CurrentFileModel>(multi.model);
  const receipt = signal('idle');
  const room = signal(false);
  const reject = signal(false);
  const fullscreen = signal(false);
  let focusStageDraft: (() => void) | null = null;
  const quotes = signal<QuoteRef[]>([]);
  const draft = signal('');
  const session = {
    draft,
    changeDraft: (text: string) => draft.set(text),
    quotes,
    editable: () => true,
    run: () => null,
    sendBlock: () => null,
    attachments: { files: () => [] },
    askSideWithQuotes: () => {},
    submit: ({ text }: { text: string }) => {
      receipt.set(['sent', text, ...quotes().map((quote) => quote.label)].join(' '));
    },
  } as unknown as ComposerSession<JSX.Element>;

  return (
    <View style={{ flex: 1, minHeight: 0, padding: 8, gap: 8 }}>
      <View style={{ flexDirection: 'row', gap: 6 }}>
        <View
          role="button"
          accessibilityLabel="Open Multi Sheet"
          onPress={() => active.set(multi.model)}
        >
          <Text>Open Multi Sheet</Text>
        </View>
        <View
          role="button"
          accessibilityLabel="Open Truncated Paged"
          onPress={() => active.set(truncated.model)}
        >
          <Text>Open Truncated Paged</Text>
        </View>
        <View
          role="button"
          accessibilityLabel="Open Byte Capped"
          onPress={() => active.set(byteCapped.model)}
        >
          <Text>Open Byte Capped</Text>
        </View>
        <View
          role="button"
          accessibilityLabel="Open Locked Sheet"
          onPress={() => active.set(locked.model)}
        >
          <Text>Open Locked Sheet</Text>
        </View>
        <View
          role="button"
          accessibilityLabel="Resolve Slow Sheet"
          onPress={() => {
            while (pendingSlowResolvers.length > 0) {
              pendingSlowResolvers.shift()?.();
            }
          }}
        >
          <Text>Resolve Slow Sheet</Text>
        </View>
        <Text>{`opened:${openCount()} refreshed:${refreshCount()}`}</Text>
      </View>
      <View style={{ flexDirection: 'row', gap: 8 }}>
        <View role="button" accessibilityLabel="Room mode" onPress={() => room.set(true)}>
          <Text>Room</Text>
        </View>
        <View
          role="button"
          accessibilityLabel="Toggle rejection"
          onPress={() => reject.set(!reject())}
        >
          <Text>Reject</Text>
        </View>
        <View
          role="button"
          accessibilityLabel="Enter fullscreen"
          onPress={() => fullscreen.set(true)}
        >
          <Text>Fullscreen</Text>
        </View>
        <Text>{receipt()}</Text>
      </View>
      <View style={{ flex: 1, minHeight: 0 }}>
        <Each of={[active()]} key={(m) => m}>
          {(model) => (
            <CurrentFile
              model={model()}
              openImageViewer={() => {}}
              onAsk={(quote) => {
                receipt.set('file ' + quote.text);
                return true;
              }}
              selectionAsk={{
                mode: () => (room() ? 'roomDraft' : 'send'),
                deliver: (quote, text, action) => {
                  if (reject()) return false;
                  if (fullscreen() && action === 'insert') {
                    quotes.set([...quotes(), quote]);
                    draft.set(text);
                    focusStageDraft?.();
                    return true;
                  }
                  receipt.set([action, text, quote.text].join(' ').replaceAll('\n', ' / '));
                  return true;
                },
              }}
            />
          )}
        </Each>
      </View>
      <If when={fullscreen()}>
        <View
          style={{ position: 'absolute', left: 24, right: 24, bottom: 16, alignItems: 'center' }}
        >
          <StageFloatingComposer
            hidden={active().workbookQuestion?.editing()}
            attachFocus={(focus) => {
              focusStageDraft = focus;
            }}
            title={() => 'Workbook review'}
            session={() => session}
            stop={() => {}}
            exitFullscreen={() => fullscreen.set(false)}
            transcript={() => null}
          />
        </View>
      </If>
    </View>
  );
});
