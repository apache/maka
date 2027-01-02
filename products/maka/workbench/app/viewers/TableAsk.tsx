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

import { cleanup, computed, effect, inputAction, platform, signal, Text, View } from 'nsh';
import type { DataTableRef, DataTableSelection } from 'nsh/base';
import { tr } from '../locale';
import { buildTableQuote, workbookRange } from '../stageFileQuote';
import { Button, FONT_SIZES, Tooltip, useResolvedTheme } from '@maka-agent/ui';
import {
  createSelectionEditor,
  pageLabels,
  type SelectionAsk,
  type Snapshot,
} from './SelectionAsk';
import type { CsvPage } from './CsvTableView';
import type { SpreadsheetPreviewReady } from './SpreadsheetView';

type Point = { x: number; y: number };
export type TableAskController = ReturnType<typeof createTableAsk>;

type Workbook = {
  active(): SpreadsheetPreviewReady;
  pages(): Iterable<SpreadsheetPreviewReady>;
  loading(): boolean;
  failed(): boolean;
};

export function createTableAsk(ask: SelectionAsk, source: Workbook | { csv(): CsvPage }) {
  const workbook = 'csv' in source ? null : source;
  const active = 'csv' in source ? source.csv : source.active;
  const q = ask.question;
  const tableSelection = signal<DataTableSelection | null>(null);
  const order = signal<number[] | null>(null);
  const snapshot = q.snapshot;
  const matches = (s: Snapshot) => {
    if (s.kind !== 'table') return false;
    const page = active();
    return 'parsed' in page
      ? page === s.page
      : 'activeSheet' in s.page &&
          s.page.activeSheet === page.activeSheet &&
          s.page.version === page.version;
  };
  const editor = createSelectionEditor(ask, matches, () => table?.focus());
  const { point, error, mode, close, anchor } = editor;
  const accepted = q.accepted;
  const canOpen = () =>
    ask.current() &&
    !workbook?.failed() &&
    !workbook?.loading() &&
    !snapshot() &&
    mode() !== 'unavailable';
  let table: DataTableRef | undefined;
  let pointer: { selected: boolean; release?: Point } | undefined;
  let mounted = true;
  const normalize = (s: DataTableSelection | null) =>
    s ? workbookRange(s, active().headers, order()) : null;
  const range = computed(() => normalize(tableSelection()));
  const dock = () => {
    if (pointer?.release) pointer = undefined;
    point.set(null);
  };
  const resetSelection = () => {
    table?.select(null);
    tableSelection.set(null);
    dock();
    error.set('');
  };
  cleanup(() => {
    mounted = false;
  });
  effect(() => {
    q.generation();
    resetSelection();
  });
  effect(() => {
    const s = snapshot();
    if (!ask.current() || (s && !matches(s))) {
      q.verification.set(null);
      close();
      resetSelection();
    } else if (!s && workbook?.failed()) resetSelection();
  });
  const classes = computed(() => {
    const cells: { row: number; column: number; class: string }[] = [];
    const s = snapshot();
    if (s?.kind === 'table' && matches(s)) {
      for (let row = s.range.firstRow; row <= s.range.lastRow; row++) {
        for (const column of s.range.columns)
          cells.push({ row, column, class: 'bg-amber-400/30 underline' });
      }
    }
    return cells;
  });
  const open = inputAction(async () => {
    if (!mounted || !canOpen() || !table || !range()) return;
    const grid = table;
    const selected = tableSelection();
    const page = active();
    const selection = await grid.selection();
    if (
      !mounted ||
      table !== grid ||
      selected !== tableSelection() ||
      !canOpen() ||
      page !== active()
    )
      return;
    const cells = normalize(selection);
    if (!cells || cells.address !== range()?.address) {
      resetSelection();
      return;
    }
    const warning = tr('Some cells may be shortened.');
    const preview =
      'parsed' in page && page.dirty ? tr('Unsaved preview values') : tr('Preview values');
    const data =
      'csv' in source ? source.csv().parsed : { active: source.active(), cached: source.pages() };
    const result = buildTableQuote(cells, data, ask.source, preview, warning);
    if (result.kind !== 'ready') {
      error.set(
        result.kind === 'tooLarge'
          ? tr('Selection exceeds 4,000 bytes. Select fewer cells.')
          : tr('Some selected rows are not loaded. Select a smaller range.'),
      );
      point.set(null);
      return;
    }
    accepted.set(false);
    snapshot.set({
      kind: 'table',
      range: cells,
      quote: result.quote,
      truncated: result.truncated,
      page,
    });
    error.set('');
    table.select(null);
    tableSelection.set(null);
  }, null);
  const label = () =>
    tr('Ask about {source}', {
      source: [ask.source, ...pageLabels(active()), range()?.address].join(' · '),
    });
  const buttonLabel = () => {
    const a = range()?.address ?? '';
    return tr('Ask') + ' ' + (a.length > 14 ? a.slice(0, 13) + '…' : a) + ' ↵';
  };
  const floatingWidth = signal(0);
  const placement = computed(() => {
    if (!canOpen() || !range()) return null;
    const p = point();
    if (!p || platform.idiom === 'terminal') return 'toolbar';
    if (p.x < 0 || p.x > editor.width() || p.y < 0 || p.y > editor.height()) return 'toolbar';
    return 'floating';
  });
  const button = (floating: boolean) => (
    <Button
      emphasis="primary"
      size="sm"
      label={buttonLabel()}
      accessibilityLabel={label()}
      icon={floating ? 'conversation' : undefined}
      onPress={open}
    />
  );
  return {
    bind(node: DataTableRef) {
      table = node;
      pointer = undefined;
      order.set(null);
      tableSelection.set(null);
      point.set(null);
      error.set('');
    },
    select(s: DataTableSelection | null) {
      if (pointer && s?.row != null && s.column != null) pointer.selected = true;
      tableSelection.set(s);
      if (!snapshot()) {
        point.set(null);
        accepted.set(false);
        error.set('');
      }
    },
    beginPointer() {
      pointer = { selected: false };
    },
    cellPress(event: { column?: number | null }) {
      if (pointer && event.column != null) pointer.selected = true;
    },
    cancelPointer() {
      pointer = undefined;
    },
    endPointer() {
      const ended = pointer;
      if (!ended) return;
      // On macOS MouseUp precedes touch end and the table's press callback.
      requestAnimationFrame(() => {
        if (ended !== pointer) return;
        pointer = undefined;
        if (ended.selected && ended.release && mounted && range() && canOpen())
          point.set(ended.release);
      });
    },
    release(p: Point) {
      if (pointer) pointer.release = p;
    },
    move(keys: readonly string[]) {
      order.set(keys.map((k) => Number(k.slice(1))));
      resetSelection();
    },
    resize(w: number, h: number) {
      if (editor.resize(w, h)) dock();
    },
    dock,
    leave(next: () => void) {
      q.leave(() => {
        if (!mounted) return;
        close();
        resetSelection();
        next();
      });
    },
    classes,
    open,
    toolbar: () => <If when={placement() === 'toolbar'}>{button(false)}</If>,
    status: () => (
      <If when={!snapshot() && !!ask.delivery}>
        <If when={!!error() || (!!tableSelection() && !range())}>
          <Text
            style={{
              fontSize: FONT_SIZES.secondary,
              lineHeight: useResolvedTheme().terminal ? 16 : 20,
              color: useResolvedTheme().surfaces.panel.foregrounds.secondary,
            }}
          >
            {error() || tr('Select cells to ask about their values.')}
          </Text>
        </If>
        {editor.viewChat()}
      </If>
    ),
    overlay: () => (
      <>
        <If when={placement() === 'floating'}>
          <View
            tooltip={<Tooltip content={label()} />}
            onLayout={({ bounds }) => {
              if (bounds.size.width > editor.width() || bounds.size.height > editor.height())
                dock();
              else floatingWidth.set(bounds.size.width);
            }}
            style={{ position: 'absolute', ...anchor(floatingWidth(), 34) }}
          >
            {button(true)}
          </View>
        </If>
        {editor.panel()}
      </>
    ),
  };
}
