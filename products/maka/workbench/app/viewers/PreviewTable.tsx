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

import { platform, Text, View } from 'nsh';
import {
  DataTable,
  type DataTableColumn,
  type DataTableRange,
  type DataTableStyles,
} from 'nsh/base';
import { tr } from '../locale';
import {
  C,
  captionTextStyle,
  fontSizes,
  fontWeights,
  ink,
  lineWidth,
  radius,
  stateLayer,
} from '../ui';
import type { TableAskController } from './TableAsk';

function dataTableStyles(): DataTableStyles {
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

export function PreviewTable(props: {
  ask: TableAskController;
  identity(): string | object;
  columns(): DataTableColumn[];
  rows(): string[][];
  offset(): number;
  total(): number;
  onVisibleRowsChange(range: DataTableRange): void;
  label: string;
}) {
  const terminal = platform.idiom === 'terminal';
  const ask = props.ask;
  return (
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
        <Each of={[props.identity()]} key={(key) => key}>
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
              columns={props.columns()}
              data={props.rows()}
              dataStart={props.offset()}
              rowCount={props.total()}
              onVisibleColumnsChange={ask.dock}
              onVisibleRowsChange={({ range }) => {
                ask.dock();
                props.onVisibleRowsChange(range);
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
              accessibilityLabel={props.label}
              styles={dataTableStyles()}
              style={{ flex: 1, minHeight: 0 }}
              empty={
                <View style={{ padding: 16, alignItems: 'center', justifyContent: 'center' }}>
                  <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('No data rows')}</Text>
                </View>
              }
            />
          )}
        </Each>
      </View>
      {ask.overlay()}
    </View>
  );
}
