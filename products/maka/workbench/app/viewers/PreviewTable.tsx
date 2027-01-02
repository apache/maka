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

import { Text, View } from 'nsh';
import {
  DataTable,
  type DataTableColumn,
  type DataTableRange,
  type DataTableStyles,
} from 'nsh/base';
import {
  darkBackground,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  type ResolvedTheme,
  useResolvedTheme,
} from '@maka-agent/ui';
import { tr } from '../locale';
import type { TableAskController } from './TableAsk';

export function dataTableStyles(theme: ResolvedTheme): DataTableStyles {
  const c = theme.colors;
  const fg = theme.surfaces.inline.foregrounds;
  // Keep selection/hover overlays translucent on desktop so DataTable's multi-cell
  // selectionFill layer never paints an opaque cover over non-active cell text.
  const selectedBg = theme.states.selected;
  if (theme.terminal) {
    return {
      root: {
        borderWidth: 1,
        borderColor: c.line,
        color: fg.text,
      },
      header: {
        color: fg.secondary,
      },
      headerCellSelected: {
        backgroundColor: selectedBg,
      },
      rowSelected: {
        backgroundColor: selectedBg,
      },
      cellSelected: {
        backgroundColor: selectedBg,
      },
      rowHeader: {
        color: fg.muted,
      },
      rowHeaderHighlighted: {
        color: fg.text,
      },
      selectionFill: {
        backgroundColor: selectedBg,
      },
    };
  }

  const lw = theme.geometry.lineWidth;
  const inlineBg = theme.surfaces.inline.background;
  const oddBg = theme.surfaces.group.background;
  const hoverBg = resolveOpaqueLayer(theme.states.hover, inlineBg);
  const oddHoverBg = resolveOpaqueLayer(theme.states.hover, oddBg);
  const selectedRowBg = resolveOpaqueLayer(selectedBg, inlineBg);
  const oddSelectedRowBg = resolveOpaqueLayer(selectedBg, oddBg);
  const colSelectedBg = resolveOpaqueLayer(theme.states.quiet, inlineBg);
  const oddColSelectedBg = resolveOpaqueLayer(theme.states.quiet, oddBg);
  const contrastCtx = { dark: darkBackground(inlineBg), highContrast: theme.highContrast };
  const bodyTextColor = resolveReadableToneAcross(
    fg.text,
    [
      inlineBg,
      oddBg,
      hoverBg,
      oddHoverBg,
      selectedRowBg,
      oddSelectedRowBg,
      colSelectedBg,
      oddColSelectedBg,
    ],
    contrastCtx,
  );
  const rowHeaderColor = resolveReadableToneAcross(
    fg.muted,
    [inlineBg, oddBg, hoverBg, oddHoverBg, selectedRowBg, oddSelectedRowBg],
    contrastCtx,
  );
  const rowHeaderHighlightedColor = resolveReadableToneAcross(
    fg.text,
    [selectedRowBg, oddSelectedRowBg],
    contrastCtx,
  );
  return {
    root: {
      backgroundColor: inlineBg,
      borderRadius: lookRadius(theme.look, 8),
      borderWidth: lw,
      borderColor: c.line,
      color: bodyTextColor,
    },
    header: {
      backgroundColor: theme.surfaces.group.background,
      borderBottomWidth: lw,
      borderColor: c.line,
      color: theme.surfaces.group.foregrounds.secondary,
    },
    headerCell: {
      paddingHorizontal: 8,
      fontWeight: FONT_WEIGHTS.medium,
    },
    headerCellSelected: {
      backgroundColor: selectedBg,
    },
    headerCellDragging: {
      opacity: 0.6,
    },
    resizeHandle: {
      backgroundColor: c.lineSoft,
    },
    moveIndicator: {
      backgroundColor: c.accent,
    },
    row: {
      borderBottomWidth: lw,
      borderColor: c.lineSoft,
    },
    rowOdd: {
      backgroundColor: oddBg,
    },
    rowHover: {
      backgroundColor: theme.states.hover,
    },
    rowSelected: {
      backgroundColor: selectedBg,
    },
    cell: {
      paddingHorizontal: 8,
    },
    cellSelected: {
      borderWidth: 1,
      borderColor: c.accent,
    },
    cellColumnSelected: {
      backgroundColor: theme.states.quiet,
    },
    rowHeader: {
      color: rowHeaderColor,
      paddingHorizontal: 6,
      borderRightWidth: lw,
      borderColor: c.lineSoft,
    },
    rowHeaderCorner: {
      backgroundColor: theme.surfaces.group.background,
      borderRightWidth: lw,
      borderColor: c.lineSoft,
    },
    rowHeaderHighlighted: {
      backgroundColor: selectedRowBg,
      color: rowHeaderHighlightedColor,
    },
    selectionFill: {
      backgroundColor: selectedBg,
    },
    selectionOutline: {
      borderWidth: 1,
      borderColor: c.accent,
    },
    fixedEdge: {
      backgroundColor: c.line,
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
  const theme = () => useResolvedTheme();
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
              rowHeight={theme().terminal ? undefined : 28}
              headerHeight={theme().terminal ? undefined : 30}
              fontSize={FONT_SIZES.secondary}
              stripe={!theme().terminal}
              rowHeader
              rowSelectable
              columnSelectable
              cellSelectable
              cellRangeSelectable
              resizableColumns
              movableColumns
              loopSelection={false}
              accessibilityLabel={props.label}
              styles={dataTableStyles(theme())}
              style={{ flex: 1, minHeight: 0 }}
              empty={
                <View style={{ padding: 16, alignItems: 'center', justifyContent: 'center' }}>
                  <Text
                    style={{
                      fontSize: FONT_SIZES.secondary,
                      lineHeight: theme().terminal ? 16 : 20,
                      color: theme().surfaces.inline.foregrounds.muted,
                    }}
                  >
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
  );
}
