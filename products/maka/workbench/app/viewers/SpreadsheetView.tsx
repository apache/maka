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

import {
  cleanup,
  computed,
  effect,
  inputAction,
  type JSX,
  platform,
  Scroll,
  signal,
  Text,
  untracked,
  View,
} from 'nsh';
import { DataTable, type DataTableColumn, type DataTableRange } from 'nsh/base';
import type { Output } from '../host';
import { InlineCallout } from '../Feedback';
import { Icon } from '../Icon';
import { tr } from '../locale';
import { formatCount } from '../numberFormat';
import { errorText, renderText } from '../text';
import {
  Button,
  bodyTextStyle,
  C,
  captionTextStyle,
  controlStyle,
  fontSizes,
  fontWeights,
  lineWidth,
  quietFocusStyle,
  radius,
  selectedRowStyle,
  textTooltip,
} from '../ui';
import { dataTableStyles } from './CsvTableView';
import { createWorkbookAsk, type WorkbookAsk } from './WorkbookAsk';
import {
  computeShortPageFollowUpOffset,
  computeSpreadsheetFetchOffset,
  isSpreadsheetNumericColumn,
  needsSpreadsheetPageFetch,
  observeEffectiveSpreadsheetPageSize,
  SPREADSHEET_PAGE_ROWS,
} from './spreadsheet';

export type SpreadsheetPreviewOutput = Output<'agent', 'previewSpreadsheet'>;
export type SpreadsheetPreviewReady = Extract<SpreadsheetPreviewOutput, { kind: 'ready' }>;

export type SpreadsheetPageRequest = {
  sheet?: string;
  rowOffset: number;
  rowLimit: number;
  expectedVersion?: string;
};

const MAX_CACHED_PAGES = 16;

function truncationMessage(data: SpreadsheetPreviewReady): string | null {
  const parts: string[] = [];
  if (data.rowsTruncated && data.colsTruncated) {
    parts.push(
      tr(
        'Showing the first {rows} rows and {cols} columns ({omittedRows} rows and {omittedCols} columns omitted).',
        {
          rows: formatCount(data.totalRows),
          cols: formatCount(data.totalCols),
          omittedRows: formatCount(data.omittedRows),
          omittedCols: formatCount(data.omittedCols),
        },
      ),
    );
  } else if (data.rowsTruncated) {
    parts.push(
      tr('Showing the first {rows} rows ({omitted} more omitted).', {
        rows: formatCount(data.totalRows),
        omitted: formatCount(data.omittedRows),
      }),
    );
  } else if (data.colsTruncated) {
    parts.push(
      tr('Showing the first {cols} columns ({omitted} more omitted).', {
        cols: formatCount(data.totalCols),
        omitted: formatCount(data.omittedCols),
      }),
    );
  }
  if (data.cellsTruncated) {
    parts.push(tr('Some cells exceeded the preview length limit and were shortened.'));
  }
  if (data.sheetsTruncated) {
    parts.push(
      tr('Showing the first {shown} of {total} sheets.', {
        shown: formatCount(data.sheets.length),
        total: formatCount(data.totalSheets),
      }),
    );
  }
  return parts.length > 0 ? parts.join(' ') : null;
}

export function SpreadsheetView(props: {
  initial: () => SpreadsheetPreviewReady;
  loadPage: (request: SpreadsheetPageRequest) => Promise<SpreadsheetPreviewOutput>;
  onRefresh: () => void;
  onOpenInDefaultApp?: () => void;
  actions?: JSX.Element;
  ask: WorkbookAsk;
}) {
  const terminal = platform.idiom === 'terminal';
  let lastInitial = untracked(props.initial);
  const frozen = untracked(props.ask.question.snapshot)?.page;
  const active = signal(frozen?.version === lastInitial.version ? frozen : lastInitial);
  const loadingKind = signal<'none' | 'sheet' | 'rows'>('none');
  const pendingSheet = signal<string | null>(null);
  const pageError = signal<{ message: string; retry(): void } | null>(null);

  let mounted = true;
  let requestSeq = 0;
  let inFlightKey: string | null = null;
  const pageCache = new Map<string, SpreadsheetPreviewReady>();
  const columnCache = new Map<string, DataTableColumn[]>();
  const effectivePageSizeBySheet = new Map<string, number>();
  let lastVisibleRange: DataTableRange | null = null;

  const cacheKey = (sheet: string, offset: number) => `${sheet}\0${offset}`;
  const sheetKey = (version: string, sheet: string) => `${version}\0${sheet}`;
  const columnCacheKey = sheetKey;
  const getEffectivePageSize = (version: string, sheet: string) =>
    effectivePageSizeBySheet.get(sheetKey(version, sheet)) ?? SPREADSHEET_PAGE_ROWS;
  const observePageSize = (preview: SpreadsheetPreviewReady) => {
    const key = sheetKey(preview.version, preview.activeSheet);
    const prev = effectivePageSizeBySheet.get(key) ?? SPREADSHEET_PAGE_ROWS;
    const next = observeEffectiveSpreadsheetPageSize(
      prev,
      preview.rowOffset,
      preview.rows.length,
      preview.totalRows,
      SPREADSHEET_PAGE_ROWS,
    );
    effectivePageSizeBySheet.set(key, next);
    return next;
  };
  const rememberPage = (preview: SpreadsheetPreviewReady) => {
    observePageSize(preview);
    const key = cacheKey(preview.activeSheet, preview.rowOffset);
    if (pageCache.has(key)) pageCache.delete(key);
    pageCache.set(key, preview);
    if (pageCache.size > MAX_CACHED_PAGES) {
      const oldest = pageCache.keys().next().value;
      if (oldest !== undefined) pageCache.delete(oldest);
    }
  };
  rememberPage(lastInitial);
  if (untracked(active) !== lastInitial) rememberPage(untracked(active));
  const ask = createWorkbookAsk({
    ask: props.ask,
    active,
    pages: () => pageCache.values(),
    loading: () => loadingKind() !== 'none',
    failed: () => !!pageError(),
  });

  cleanup(() => {
    mounted = false;
    requestSeq += 1;
  });

  const fetchPage = (
    sheet: string,
    rowOffset: number,
    kind: 'sheet' | 'rows',
    expectedVersion: string,
    remainingShortPageRetries = 2,
  ) => {
    const key = cacheKey(sheet, rowOffset);
    const cached = pageCache.get(key);
    const cachedCoversViewport =
      kind !== 'rows' ||
      lastVisibleRange === null ||
      (cached !== undefined &&
        lastVisibleRange.start >= cached.rowOffset &&
        (lastVisibleRange.start < cached.rowOffset + cached.rows.length ||
          cached.rowOffset + cached.rows.length >= cached.totalRows));
    if (cached && cached.version === expectedVersion && cachedCoversViewport) {
      // Invalidate any slower in-flight RPC so it cannot overwrite this cached sheet/page.
      requestSeq += 1;
      inFlightKey = null;
      pageError.set(null);
      pendingSheet.set(null);
      loadingKind.set('none');
      active.set(cached);
      return;
    }
    if (kind === 'rows' && inFlightKey === key) return;

    const seq = ++requestSeq;
    inFlightKey = key;
    loadingKind.set(kind);
    if (kind === 'sheet') {
      lastVisibleRange = null;
      pendingSheet.set(sheet);
    }
    pageError.set(null);
    const retry = () => fetchPage(sheet, rowOffset, kind, expectedVersion);

    void props
      .loadPage({
        sheet,
        rowOffset,
        rowLimit: SPREADSHEET_PAGE_ROWS,
        expectedVersion,
      })
      .then((result) => {
        if (!mounted || seq !== requestSeq) return;
        inFlightKey = null;
        loadingKind.set('none');
        pendingSheet.set(null);
        if (result.kind === 'ready') {
          rememberPage(result);
          active.set(result);
          // If the backend shortened this page due to its 512 KiB JSON budget before reaching the
          // current viewport (e.g. scrolling into wider rows), issue a bounded follow-up fetch.
          if (kind === 'rows' && lastVisibleRange !== null && remainingShortPageRetries > 0) {
            const effectiveSize = getEffectivePageSize(result.version, result.activeSheet);
            const followUp = computeShortPageFollowUpOffset(
              result.totalRows,
              result.rowOffset,
              result.rowOffset + result.rows.length,
              lastVisibleRange.start,
              lastVisibleRange.end,
              effectiveSize,
              remainingShortPageRetries === 1,
            );
            if (followUp !== null && followUp !== result.rowOffset) {
              fetchPage(
                result.activeSheet,
                followUp,
                'rows',
                result.version,
                remainingShortPageRetries - 1,
              );
            }
          }
          return;
        }
        if (
          result.kind === 'version_mismatch' ||
          result.kind === 'absent' ||
          result.kind === 'unsupported'
        ) {
          props.onRefresh();
          return;
        }
        pageError.set({ message: tr('Could not load this sheet. Refresh to try again.'), retry });
      })
      .catch((reason) => {
        if (!mounted || seq !== requestSeq) return;
        inFlightKey = null;
        loadingKind.set('none');
        pendingSheet.set(null);
        pageError.set({
          message: renderText(errorText(reason, 'Could not load this sheet.')),
          retry,
        });
      });
  };

  effect(() => {
    const next = props.initial();
    if (next === lastInitial) return;
    const previous = lastInitial;
    lastInitial = next;
    if (next.version === previous.version) {
      untracked(() => pageError()?.retry());
      return;
    }
    const previousSheet = untracked(active).activeSheet;
    lastVisibleRange = null;
    requestSeq += 1;
    inFlightKey = null;
    pageCache.clear();
    columnCache.clear();
    effectivePageSizeBySheet.clear();
    rememberPage(next);
    pageError.set(null);
    pendingSheet.set(null);
    loadingKind.set('none');
    active.set(next);

    if (
      previousSheet &&
      previousSheet !== next.activeSheet &&
      next.sheets.includes(previousSheet)
    ) {
      fetchPage(previousSheet, 0, 'sheet', next.version);
    }
  });

  const selectSheet = (sheet: string) => {
    const current = active();
    if (sheet === current.activeSheet && pendingSheet() === null) return;
    ask.leave(() => {
      lastVisibleRange = null;
      fetchPage(sheet, 0, 'sheet', current.version);
    });
  };

  const handleVisibleRowsChange = (range: DataTableRange) => {
    // Ignore scroll pagination from the outgoing sheet while a sheet switch is in flight.
    if (pendingSheet() !== null || pageError()) return;
    lastVisibleRange = range;
    const current = active();
    if (current.totalRows <= 0) return;
    const loadedStart = current.rowOffset;
    const loadedEnd = current.rowOffset + current.rows.length;
    if (
      !needsSpreadsheetPageFetch(loadedStart, loadedEnd, current.totalRows, range.start, range.end)
    ) {
      return;
    }

    const effectivePageSize = getEffectivePageSize(current.version, current.activeSheet);
    let nextOffset = computeSpreadsheetFetchOffset(
      current.totalRows,
      range.start,
      range.end,
      effectivePageSize,
    );
    if (nextOffset === current.rowOffset) {
      if (range.start >= loadedEnd && loadedEnd < current.totalRows) {
        nextOffset = Math.max(0, Math.min(current.totalRows - 1, range.start));
      } else if (range.start < loadedStart) {
        nextOffset = Math.max(0, range.start - Math.floor(effectivePageSize / 2));
      } else {
        return;
      }
    }
    fetchPage(current.activeSheet, nextOffset, 'rows', current.version);
  };

  const columns = computed<DataTableColumn[]>(
    () => {
      const data = active();
      const key = columnCacheKey(data.version, data.activeSheet);
      const cached = columnCache.get(key);
      if (cached && cached.length === data.headers.length) {
        return cached;
      }
      const sampleRows =
        data.rowOffset === 0
          ? data.rows
          : (pageCache.get(cacheKey(data.activeSheet, 0))?.rows ?? data.rows);
      const built = data.headers.map((title, index) => {
        const numeric = isSpreadsheetNumericColumn(sampleRows, index);
        return {
          key: `c${index}`,
          title,
          align: numeric ? ('end' as const) : ('start' as const),
          width: 120,
          minWidth: 56,
          maxWidth: 420,
          fitPadding: 16,
          autoFit: true,
          grow: numeric ? 0 : 1,
          resizable: true,
          movable: true,
          selectable: true,
        };
      });
      columnCache.set(key, built);
      return built;
    },
    { equals: (left, right) => left === right },
  );

  const hasNoSheets = () => active().sheets.length === 0;
  const isSheetEmpty = () => {
    const data = active();
    return data.totalCols === 0 && data.totalRows === 0;
  };
  const truncation = () => truncationMessage(active());

  const summary = () => {
    const data = active();
    if (data.sheets.length === 0) {
      return tr('0 sheets');
    }
    if (data.totalSheets <= 1) {
      return tr('{rows} rows × {cols} columns', {
        rows: formatCount(data.totalRows),
        cols: formatCount(data.totalCols),
      });
    }
    if (data.sheetsTruncated) {
      return tr('{rows} rows × {cols} columns · {shown}/{total} sheets', {
        rows: formatCount(data.totalRows),
        cols: formatCount(data.totalCols),
        shown: formatCount(data.sheets.length),
        total: formatCount(data.totalSheets),
      });
    }
    return tr('{rows} rows × {cols} columns · {sheets} sheets', {
      rows: formatCount(data.totalRows),
      cols: formatCount(data.totalCols),
      sheets: formatCount(data.totalSheets),
    });
  };

  const loadingStatus = () => {
    const kind = loadingKind();
    if (kind === 'sheet') return tr('Loading sheet…');
    if (kind === 'rows') return tr('Loading rows…');
    return '';
  };

  return (
    <View style={{ flex: 1, minHeight: 0, gap: 6 }}>
      <If when={active().sheets.length > 0 || props.actions !== undefined}>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
          <If
            when={active().sheets.length > 1}
            else={
              <View
                style={{
                  flex: 1,
                  minWidth: 0,
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                }}
              >
                <If when={active().sheets.length === 1}>
                  <View
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 5,
                      paddingHorizontal: terminal ? 0 : 8,
                      paddingVertical: terminal ? 0 : 4,
                      borderRadius: terminal ? 0 : radius(6),
                      backgroundColor: terminal ? undefined : C.surface,
                      borderWidth: terminal ? 0 : lineWidth(),
                      borderColor: C.line,
                    }}
                  >
                    <Icon name="mosaic" size={13} color={C.secondary} />
                    <Text
                      style={[
                        {
                          ...captionTextStyle,
                          color: C.text,
                          fontWeight: fontWeights.medium,
                          numberOfLines: 1,
                          textOverflow: 'ellipsis',
                        },
                        { userSelect: 'none' },
                      ]}
                    >
                      {active().activeSheet}
                    </Text>
                  </View>
                </If>
              </View>
            }
          >
            <Scroll
              horizontal
              focusable={false}
              accessibilityLabel={tr('Workbook sheets')}
              style={{ flex: 1, minWidth: 0 }}
            >
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
                <Each
                  of={active().sheets.map((name, index) => ({ name, index }))}
                  key={(item) => `${item.index}\0${item.name}`}
                >
                  {(item) => {
                    const name = () => item().name;
                    const isSelected = () =>
                      pendingSheet() !== null
                        ? pendingSheet() === name()
                        : active().activeSheetIndex === item().index;
                    return (
                      <Button
                        accessibilityLabel={name()}
                        tooltip={textTooltip(name)}
                        selected={isSelected()}
                        onPress={inputAction(() => selectSheet(name()), null)}
                        style={{
                          ...controlStyle(),
                          minHeight: terminal ? undefined : 26,
                          paddingHorizontal: terminal ? 1 : 9,
                          paddingVertical: terminal ? 0 : 3,
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 5,
                        }}
                        selectedStyle={selectedRowStyle()}
                        focusStyle={quietFocusStyle()}
                      >
                        <Text
                          style={{
                            ...captionTextStyle,
                            color: isSelected() ? C.text : C.secondary,
                            fontWeight: isSelected() ? fontWeights.medium : fontWeights.regular,
                          }}
                        >
                          {name()}
                        </Text>
                      </Button>
                    );
                  }}
                </Each>
                <If when={active().sheetsTruncated}>
                  <Text
                    style={[
                      {
                        ...captionTextStyle,
                        color: C.muted,
                        paddingHorizontal: 4,
                      },
                      { userSelect: 'none' },
                    ]}
                  >
                    {`+${formatCount(active().totalSheets - active().sheets.length)}`}
                  </Text>
                </If>
              </View>
            </Scroll>
          </If>
          {ask.toolbar()}
          <If when={props.actions !== undefined}>{props.actions}</If>
        </View>
      </If>

      {ask.status()}
      <If when={Boolean(pageError())}>
        <InlineCallout
          tone="danger"
          message={pageError()?.message ?? ''}
          action={{ label: tr('Refresh'), onPress: inputAction(props.onRefresh, null) }}
        />
      </If>

      <If when={truncation() !== null}>
        <InlineCallout
          tone="warning"
          message={truncation()!}
          action={
            props.onOpenInDefaultApp
              ? { label: tr('Open in default app'), onPress: props.onOpenInDefaultApp }
              : undefined
          }
        />
      </If>

      <If
        when={!hasNoSheets() && !isSheetEmpty()}
        else={
          <View
            style={{
              flex: 1,
              minHeight: 0,
              padding: 16,
              gap: 12,
              justifyContent: 'center',
              alignItems: 'center',
              borderRadius: terminal ? 0 : radius(8),
              borderWidth: terminal ? 1 : lineWidth(),
              borderColor: C.line,
              backgroundColor: terminal ? undefined : C.card,
            }}
          >
            <View
              accessibilityElementsHidden
              style={[
                {
                  width: 32,
                  height: 32,
                  borderRadius: radius(8),
                  backgroundColor: C.surface,
                  alignItems: 'center',
                  justifyContent: 'center',
                },
                { pointerEvents: 'none' },
              ]}
            >
              <Icon name="mosaic" color={C.muted} />
            </View>
            <Text
              style={[
                {
                  ...bodyTextStyle,
                  color: C.secondary,
                  textAlign: 'center',
                },
                { userSelect: 'none' },
              ]}
            >
              {hasNoSheets() ? tr('This workbook has no sheets.') : tr('This sheet is empty.')}
            </Text>
          </View>
        }
      >
        <View
          style={{ flex: 1, minHeight: 0 }}
          onLayout={({ bounds }) => ask.resize(bounds.size.width, bounds.size.height)}
        >
          <View
            style={{ flex: 1, minHeight: 0 }}
            onWheel={ask.dock}
            onTouchStartCapture={ask.beginPointer}
            onTouchCancelCapture={ask.cancelPointer}
            onTouchEndCapture={ask.endPointer}
            onMouseUp={(event) => {
              if (event.button === 'left') ask.release(event.position);
            }}
          >
            <Each of={[sheetKey(active().version, active().activeSheet)]} key={(key) => key}>
              {() => (
                <DataTable
                  ref={ask.bind}
                  cellClasses={ask.classes()}
                  onColumnMove={({ order }) => ask.move(order)}
                  onColumnResize={() => {
                    ask.cancelPointer();
                    ask.dock();
                  }}
                  onRowPress={ask.cellPress}
                  onSelectionChange={({ selection }) => ask.select(selection)}
                  onRowActivate={ask.open}
                  columns={columns()}
                  data={active().rows}
                  dataStart={active().rowOffset}
                  rowCount={active().totalRows}
                  onVisibleRowsChange={({ range }) => {
                    ask.dock();
                    handleVisibleRowsChange(range);
                  }}
                  rowHeight={terminal ? undefined : 28}
                  headerHeight={terminal ? undefined : 30}
                  fontSize={fontSizes.secondary}
                  stripe={!terminal}
                  rowHeader
                  rowSelectable
                  columnSelectable
                  cellSelectable
                  cellRangeSelectable
                  resizableColumns
                  movableColumns
                  loopSelection={false}
                  accessibilityLabel={tr('Spreadsheet table')}
                  styles={dataTableStyles()}
                  style={{ flex: 1, minHeight: 0 }}
                  empty={
                    <View style={{ padding: 16, alignItems: 'center', justifyContent: 'center' }}>
                      <Text style={{ ...captionTextStyle, color: C.muted }}>
                        {tr('No data rows')}
                      </Text>
                    </View>
                  }
                />
              )}
            </Each>
          </View>
          {ask.overlay()}
        </View>
      </If>

      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 8,
          paddingHorizontal: terminal ? 0 : 2,
          minHeight: terminal ? undefined : 18,
        }}
      >
        <Text
          style={[
            {
              ...captionTextStyle,
              color: C.muted,
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            },
            { userSelect: 'none' },
          ]}
        >
          {summary()}
        </Text>
        <If when={Boolean(loadingStatus())}>
          <Text
            style={[
              {
                ...captionTextStyle,
                color: C.muted,
                flexShrink: 0,
              },
              { userSelect: 'none' },
            ]}
          >
            {loadingStatus()}
          </Text>
        </If>
      </View>
    </View>
  );
}
