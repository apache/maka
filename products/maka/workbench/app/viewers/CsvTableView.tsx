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

import { computed, platform, Text, View } from 'nsh';
import { DataTable, type DataTableColumn, type DataTableStyles } from 'nsh/base';
import { InlineCallout } from '../Feedback';
import type { FileView } from '../host';
import { Icon } from '../Icon';
import { tr } from '../locale';
import { formatCount } from '../numberFormat';
import {
  bodyTextStyle,
  C,
  captionTextStyle,
  fontSizes,
  fontWeights,
  ink,
  lineWidth,
  radius,
  stateLayer,
} from '../ui';
import {
  type CsvDelimiter,
  type CsvLineSource,
  type CsvTruncationInfo,
  type ParsedCsv,
  parseCsvLines,
  parseCsvText,
} from './csvParser';

type TextFile = Extract<FileView, { kind: 'text' }>;

const NUMERIC_SAMPLE_ROWS = 48;
const NUMERIC_CELL_RE = /^[+-]?(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?%?$/;

function isNumericColumn(rows: readonly (readonly string[])[], colIndex: number): boolean {
  let seen = 0;
  const limit = Math.min(rows.length, NUMERIC_SAMPLE_ROWS);
  for (let r = 0; r < limit; r++) {
    const raw = rows[r]?.[colIndex]?.trim() ?? '';
    if (!raw) continue;
    if (!NUMERIC_CELL_RE.test(raw)) return false;
    seen += 1;
  }
  return seen > 0;
}

function delimiterLabel(delimiter: CsvDelimiter): string {
  switch (delimiter) {
    case '\t':
      return tr('Tab');
    case ';':
      return tr('Semicolon');
    default:
      return tr('Comma');
  }
}

function truncationMessage(parsed: ParsedCsv, info: CsvTruncationInfo): string {
  switch (info.reason) {
    case 'max_rows':
      return tr('Showing the first {rows} rows. Switch to Source to view the full file.', {
        rows: formatCount(info.parsedRows),
      });
    case 'max_cols':
      return tr(
        'Showing the first {cols} columns ({omitted} more omitted). Switch to Source to view the full file.',
        {
          cols: formatCount(parsed.columnCount),
          omitted: formatCount(info.omittedCols ?? 0),
        },
      );
    case 'max_bytes':
      return tr(
        'Preview stopped at the size limit after {rows} rows. Switch to Source to view the full file.',
        {
          rows: formatCount(info.parsedRows),
        },
      );
    case 'max_field_chars':
      return tr(
        'Some cells exceeded the preview length limit and were shortened. Switch to Source to view the full file.',
      );
  }
}

function tableStyles(): DataTableStyles {
  if (platform.idiom === 'terminal') {
    return {
      root: {
        borderWidth: 1,
        borderColor: C.line,
        color: C.text,
      },
      header: {
        color: C.secondary,
      },
      headerCellSelected: {
        backgroundColor: stateLayer('selected'),
      },
      rowSelected: {
        backgroundColor: stateLayer('selected'),
      },
      cellSelected: {
        backgroundColor: stateLayer('selected'),
      },
      rowHeader: {
        color: C.muted,
      },
      rowHeaderHighlighted: {
        color: C.text,
      },
      selectionFill: {
        backgroundColor: stateLayer('selected'),
      },
    };
  }

  return {
    root: {
      backgroundColor: C.card,
      borderRadius: radius(8),
      borderWidth: lineWidth(),
      borderColor: C.line,
      color: C.text,
    },
    header: {
      backgroundColor: C.surface,
      borderBottomWidth: lineWidth(),
      borderColor: C.line,
      color: C.secondary,
    },
    headerCell: {
      paddingHorizontal: 8,
      fontWeight: fontWeights.medium,
    },
    headerCellSelected: {
      backgroundColor: stateLayer('selected'),
    },
    headerCellDragging: {
      opacity: 0.6,
    },
    resizeHandle: {
      backgroundColor: C.lineSoft,
    },
    moveIndicator: {
      backgroundColor: C.accent,
    },
    row: {
      borderBottomWidth: lineWidth(),
      borderColor: C.lineSoft,
    },
    rowOdd: {
      backgroundColor: ink(0.025),
    },
    rowHover: {
      backgroundColor: stateLayer('hover'),
    },
    rowSelected: {
      backgroundColor: stateLayer('selected'),
    },
    cell: {
      paddingHorizontal: 8,
    },
    cellSelected: {
      borderWidth: 1,
      borderColor: C.accent,
    },
    cellColumnSelected: {
      backgroundColor: ink(0.04),
    },
    rowHeader: {
      color: C.muted,
      paddingHorizontal: 6,
      borderRightWidth: lineWidth(),
      borderColor: C.lineSoft,
    },
    rowHeaderCorner: {
      backgroundColor: C.surface,
      borderRightWidth: lineWidth(),
      borderColor: C.lineSoft,
    },
    rowHeaderHighlighted: {
      backgroundColor: stateLayer('selected'),
      color: C.text,
    },
    selectionFill: {
      backgroundColor: stateLayer('selected'),
    },
    selectionOutline: {
      borderWidth: 1,
      borderColor: C.accent,
    },
    fixedEdge: {
      backgroundColor: C.line,
    },
  };
}

function parseCapturedView(fileName: string, view: TextFile, edited: string | null): ParsedCsv {
  const options = {
    fileName,
    emptyColumnTitle: (index: number) => tr('Column {index}', { index: formatCount(index + 1) }),
  };
  if (edited !== null) {
    return parseCsvText(edited, options);
  }
  const source = view.rows as Partial<CsvLineSource> & { originalText?: () => string };
  if (typeof source.at === 'function' && typeof source.length === 'number') {
    return parseCsvLines(source as CsvLineSource, options);
  }
  return parseCsvText(view.rows.originalText(), options);
}

export function CsvTableView(props: {
  fileName: string;
  view: () => TextFile;
  editedText?: () => string | null;
  onOpenSource: () => void;
}) {
  const terminal = platform.idiom === 'terminal';
  const parsed = computed(() =>
    parseCapturedView(props.fileName, props.view(), props.editedText?.() ?? null),
  );

  const columns = computed<DataTableColumn[]>(() => {
    const data = parsed();
    return data.headers.map((title, index) => {
      const numeric = isNumericColumn(data.rows, index);
      return {
        key: `c${index}`,
        title,
        align: numeric ? 'end' : 'start',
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
  });

  const isEmpty = () => {
    const data = parsed();
    return data.columnCount === 0 && data.rowCount === 0;
  };

  const summary = () => {
    const data = parsed();
    return tr('{rows} rows × {cols} columns · {delimiter}', {
      rows: formatCount(data.rowCount),
      cols: formatCount(data.columnCount),
      delimiter: delimiterLabel(data.delimiter),
    });
  };

  return (
    <View style={{ flex: 1, minHeight: 0, gap: 6 }}>
      <If when={parsed().truncated !== null}>
        <InlineCallout
          tone="warning"
          message={truncationMessage(parsed(), parsed().truncated!)}
          action={{
            label: tr('View source'),
            onPress: props.onOpenSource,
          }}
        />
      </If>

      <If
        when={!isEmpty()}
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
              {tr('This table file is empty.')}
            </Text>
          </View>
        }
      >
        <DataTable
          columns={columns()}
          data={parsed().rows}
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
          accessibilityLabel={tr('CSV table')}
          styles={tableStyles()}
          style={{ flex: 1, minHeight: 0 }}
          empty={
            <View style={{ padding: 16, alignItems: 'center', justifyContent: 'center' }}>
              <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('No data rows')}</Text>
            </View>
          }
        />
      </If>

      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'space-between',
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
      </View>
    </View>
  );
}
