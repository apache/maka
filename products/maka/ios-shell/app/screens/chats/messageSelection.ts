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

import { cleanup, Clipboard, effect, signal } from 'nsh';
import { userMessagePreview } from '../../../../../../plugins/shared/userMessagePreview';
import { selectOrderedExportables } from '../../../../workbench/app/messageExportSelectionCore';
import { tr } from '../../locale';
import {
  historyAddressKey,
  historyTurnKey,
  isCompleteHistoryRow,
  type HistoryRow,
} from '../../state/chat';
import { showToast } from '../../state/hostPool';
import { literalText, type BodyFormat } from './bodyExport';
import {
  finalReply,
  projectReply,
  shareBodyMenu,
  withinPreviewBudget,
  type ExportMessage as Message,
} from './replyShare';
import { retainAvailable } from './selectionSnapshot';

interface Turn {
  key: string;
  role: 'user' | 'assistant';
  bodies: readonly HistoryRow[];
}

function address(row: HistoryRow) {
  return historyAddressKey(row.first.position) + ':' + row.first.field;
}

function idOf(turn: Turn) {
  const row = turn.bodies[0];
  if (!row) return '';
  return turn.role === 'user' ? address(row) : (historyTurnKey(row.first) ?? '');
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
  picked: ReadonlyMap<string, Message>;
  busy: boolean;
}

export function createMessageSelection(source: {
  generation(): number | undefined;
  previewImage(rows: readonly HistoryRow[]): void;
  turns(): readonly Turn[];
  hasMoreBefore(): boolean;
  expanded(key: string): boolean;
  compact(): boolean;
}) {
  // The screen owns one conversation. Each new selection object fences older async receipts.
  const state = signal<Selection | null>(null);
  const reset = () => state.set(null);
  cleanup(reset);
  effect(() => {
    const current = state();
    if (!current) return;
    if (current.generation !== source.generation()) {
      reset();
      return;
    }
    if (current.busy || !current.picked.size) return;
    const available = source
      .turns()
      .map(candidate)
      .filter((message) => message !== undefined);
    const picked = retainAvailable(current.picked, available, unchanged);
    if (picked.size !== current.picked.size) {
      state.set({ ...current, picked });
      showToast(tr('Source unavailable'));
    }
  });

  function candidate(turn: Turn): Message | undefined {
    if (turn.role === 'assistant') {
      if (source.hasMoreBefore() && turn.key === source.turns()[0]?.key) return;
      // Only finalOutput stays in the visible tail when activity is expanded.
      return finalReply(turn.bodies);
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
    return { id: address(row), rows: [row] };
  }

  function enter(initial?: Message) {
    const generation = source.generation();
    if (generation === undefined || state()) return;
    state.set({ generation, picked: new Map(), busy: false });
    if (initial) toggle(initial);
  }

  function toggle(message: Message) {
    const current = state();
    if (!current || current.busy) return;
    const picked = new Map(current.picked);
    if (!picked.delete(message.id)) {
      // Defer large projections to the chosen text export. Picking a reply for PNG
      // must not parse and join an unbounded document before the image size check.
      if (withinPreviewBudget(message.rows) && !project(message, 'txt').trim()) {
        showToast(tr('No text to share.'));
        return;
      }
      picked.set(message.id, message);
    }
    state.set({ ...current, picked });
  }

  function clear() {
    const current = state();
    if (current && !current.busy) state.set({ ...current, picked: new Map() });
  }

  async function perform(action: 'copy' | 'share') {
    const current = state();
    if (!current || current.busy || !current.picked.size) return;
    const pending = { ...current, busy: true };
    state.set(pending);
    const { picked } = pending;
    const single = picked.size === 1 ? picked.values().next().value : undefined;
    const resolve = () => {
      const ordered = selectOrderedExportables(
        source.turns(),
        new Set(picked.keys()),
        idOf,
        (turn) => {
          const message = candidate(turn);
          const previous = message && picked.get(message.id);
          return !!message && !!previous && unchanged(previous, message);
        },
      );
      if (ordered.length !== picked.size) {
        showToast(tr('Source unavailable'));
        return;
      }
      return ordered.map((turn) => picked.get(idOf(turn))!);
    };
    const valid = () => state() === pending && pending.generation === source.generation();
    const content = (format: BodyFormat) =>
      resolve()
        ?.map((message) => project(message, format))
        .filter((text) => text.trim())
        .join('\n\n');
    const completed =
      action === 'copy'
        ? await copySelection(valid, content)
        : await shareBodyMenu(
            tr('Share or export selection…'),
            valid,
            content,
            single?.rows[0].first.role === 'assistant'
              ? () => {
                  if (resolve()) source.previewImage(single.rows);
                }
              : undefined,
          );
    if (state() === pending) state.set(completed ? null : current);
  }

  return {
    candidate,
    enter,
    toggle,
    clear,
    share: () => perform('share'),
    copy: () => perform('copy'),
    cancel: () => {
      if (!state()?.busy) reset();
    },
    active: () => state() !== null,
    busy: () => !!state()?.busy,
    count: () => state()?.picked.size ?? 0,
    selected: (message: Message) => !!state()?.picked.has(message.id),
  };
}
