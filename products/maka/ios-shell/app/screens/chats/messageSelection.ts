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

import { cleanup, Clipboard, computed, effect, signal } from 'nsh';
import { userMessagePreview } from '../../../../../../plugins/shared/userMessagePreview';
import { selectOrderedExportables } from '../../../../workbench/app/messageExportSelectionCore';
import { tr } from '../../locale';
import { historyAddressKey, isCompleteHistoryRow, type HistoryRow } from '../../state/chat';
import { showToast } from '../../state/hostPool';
import { literalText, type BodyFormat } from './bodyExport';
import {
  finalReply,
  projectReply,
  shareBodyMenu,
  withinPreviewBudget,
  type ExportMessage as Message,
} from './replyShare';
import { replySource } from './quoteSelection';
import { retainAvailable } from './selectionSnapshot';

export interface SelectionTurn {
  folded?: HistoryRow['first'];
  key: string;
  role: 'user' | 'assistant';
  bodies: readonly HistoryRow[];
}

function address(row: HistoryRow) {
  return historyAddressKey(row.first.position) + ':' + row.first.field;
}

// A steer can split one Host turn across distinct transcript items.
interface Pick extends Message {
  quotable: boolean;
  exportable?: Message;
}

export function unchanged(previous: Message, current: Message | undefined) {
  return (
    previous.id === current?.id &&
    previous.rows.length === current.rows.length &&
    current.rows.every((row, index) => {
      const old = previous.rows[index];
      return address(old) === address(row) && old.text === row.text;
    })
  );
}

function project({ rows }: Message, format: BodyFormat) {
  return rows[0].first.role === 'user'
    ? literalText(rows[0].text, format)
    : projectReply(rows, format);
}

async function copySelection(
  valid: () => boolean,
  content: (format: BodyFormat) => string | undefined,
) {
  if (!valid()) return false;
  try {
    const text = content('txt');
    if (text === undefined) return false;
    if (!text.trim()) {
      showToast(tr('No text to copy.'));
      return false;
    }
    await Clipboard.writeText(text);
  } catch {
    if (valid()) showToast(tr('Could not copy to the clipboard.'));
    return false;
  }
  if (valid()) showToast(tr('Copied'));
  return true;
}

interface Selection {
  generation: number;
  picked: ReadonlyMap<string, Pick>;
  pending?: 'quote' | 'copy' | 'share';
}

export function createMessageSelection(source: {
  generation(): number | undefined;
  previewImage(rows: readonly HistoryRow[]): void;
  turns(): readonly SelectionTurn[];
  canQuote(): boolean;
  quote(turns: readonly SelectionTurn[], current: () => boolean): Promise<boolean>;
  hasMoreBefore(): boolean;
  expanded(key: string): boolean;
  compact(): boolean;
}) {
  // The screen owns one conversation. Each new selection object fences older async receipts.
  const state = signal<Selection | null>(null);
  const reset = () => state.set(null);
  const positions = computed(() => new Map(source.turns().map((turn, i) => [turn.key, i])));
  cleanup(reset);
  effect(() => {
    const current = state();
    if (!current) return;
    if (current.generation !== source.generation()) {
      reset();
      return;
    }
    if (current.pending || !current.picked.size) return;
    const available: Pick[] = [];
    for (const key of current.picked.keys()) {
      const index = positions().get(key);
      if (index === undefined) continue;
      const next = candidate(source.turns()[index]);
      if (next) available.push(next);
    }
    const picked = retainAvailable(
      current.picked,
      available,
      (previous, next) =>
        unchanged(previous, next) &&
        (!previous.quotable || next.quotable) &&
        (!previous.exportable || unchanged(previous.exportable, next.exportable)),
    );
    if (picked.size !== current.picked.size) {
      state.set({ ...current, picked });
      showToast(tr('Source unavailable'));
    }
  });

  function candidate(turn: SelectionTurn): Pick | undefined {
    if (turn.role === 'assistant') {
      if (source.hasMoreBefore() && turn.key === source.turns()[0]?.key) return;
      // Only finalOutput stays in the visible tail when activity is expanded.
      const exportable = finalReply(turn.bodies);
      const quotable =
        source.canQuote() &&
        (!!turn.folded || turn.bodies.every(isCompleteHistoryRow)) &&
        turn.bodies.some(replySource);
      if (exportable || quotable) return { id: turn.key, rows: turn.bodies, exportable, quotable };
      return;
    }
    const [row] = turn.bodies;
    if (
      !row ||
      row.first.role !== 'user' ||
      row.first.field !== 'body' ||
      row.first.tool ||
      row.first.work ||
      row.first.sourceCitation ||
      !isCompleteHistoryRow(row) ||
      !row.text.trim()
    )
      return;
    if (!source.expanded(turn.key) && userMessagePreview(row.text, source.compact()) !== null)
      return;
    const exportable = { id: address(row), rows: [row] };
    return { id: turn.key, rows: [row], exportable, quotable: false };
  }

  function enter(initial?: Pick) {
    const generation = source.generation();
    if (generation === undefined || state()) return;
    state.set({ generation, picked: new Map() });
    if (initial) toggle(initial);
  }

  function toggle(message: Pick) {
    const current = state();
    if (!current || current.pending) return;
    const picked = new Map(current.picked);
    if (!picked.delete(message.id)) {
      // Defer large projections to the chosen text export. Picking a reply for PNG
      // must not parse and join an unbounded document before the image size check.
      const body = message.exportable;
      if (body && withinPreviewBudget(body.rows) && !project(body, 'txt').trim()) {
        if (!message.quotable) {
          showToast(tr('No text to share.'));
          return;
        }
        picked.set(message.id, { ...message, exportable: undefined });
      } else {
        picked.set(message.id, message);
      }
    }
    state.set({ ...current, picked });
  }

  function clear() {
    const current = state();
    if (current && !current.pending) state.set({ ...current, picked: new Map() });
  }

  function available(action: 'quote' | 'export') {
    const current = state();
    if (!current?.picked.size || current.pending || (action === 'quote' && !source.canQuote()))
      return false;
    for (const pick of current.picked.values()) {
      if (action === 'quote' ? !pick.quotable : !pick.exportable) return false;
    }
    return true;
  }

  async function perform(action: NonNullable<Selection['pending']>) {
    const current = state();
    const quoting = action === 'quote';
    if (!current || !available(quoting ? 'quote' : 'export')) return;
    const pending = { ...current, pending: action };
    state.set(pending);
    const valid = () =>
      state() === pending &&
      pending.generation === source.generation() &&
      (!quoting || source.canQuote());
    const { picked } = pending;
    const resolve = () => {
      const ordered = selectOrderedExportables(
        source.turns(),
        new Set(picked.keys()),
        (turn) => turn.key,
        (turn) => {
          const previous = picked.get(turn.key)!;
          const next = candidate(turn);
          return quoting
            ? !!next?.quotable && unchanged(previous, next)
            : unchanged(previous.exportable!, next?.exportable);
        },
      );
      if (ordered.length !== picked.size) {
        showToast(tr('Source unavailable'));
        return;
      }
      return ordered;
    };
    const content = (format: BodyFormat) =>
      resolve()
        ?.map((turn) => project(picked.get(turn.key)!.exportable!, format))
        .filter((text) => text.trim())
        .join('\n\n');
    let completed = false;
    try {
      if (action === 'quote') {
        const ordered = resolve();
        if (ordered) completed = await source.quote(ordered, valid);
      } else if (action === 'copy') {
        completed = await copySelection(valid, content);
      } else {
        const single = picked.size === 1 ? picked.values().next().value?.exportable : undefined;
        completed = await shareBodyMenu(
          tr('Share or export selection…'),
          valid,
          content,
          single?.rows[0].first.role === 'assistant'
            ? () => {
                if (resolve()) source.previewImage(single.rows);
              }
            : undefined,
        );
      }
    } finally {
      if (state() === pending) state.set(completed ? null : current);
    }
  }

  return {
    index: (key: string) => positions().get(key),
    candidate,
    enter,
    toggle,
    clear,
    quote: () => perform('quote'),
    canQuote: () => available('quote'),
    canExport: () => available('export'),
    quoting: () => state()?.pending === 'quote',
    share: () => perform('share'),
    copy: () => perform('copy'),
    cancel: () => {
      if (!state()?.pending || state()?.pending === 'quote') reset();
    },
    active: () => state() !== null,
    busy: () => !!state()?.pending,
    count: () => state()?.picked.size ?? 0,
    selected: (message: Pick) => !!state()?.picked.has(message.id),
  };
}
