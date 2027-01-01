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

import { cleanup, signal, Storage } from 'nsh';
import type { HistoryRowAddress } from '../../../../packages/plugin-sdk/src/index.js';
import { sameHistoryRow } from './history';
import { tr } from './locale';
import { parseHistoryRowAddress } from './sessionScrollPositionCore';
import { errorMessage } from './text';
import { toast } from './toastStore';

type Marks = Map<string, HistoryRowAddress[]>;

const storageKey = (rootId: string, sessionId: string) =>
  'maka.workbench.importantReplies.v1.' + JSON.stringify([rootId, sessionId]);

function decode(raw: string | null): Marks {
  const marks: Marks = new Map();
  if (raw === null) return marks;
  const entries: unknown = JSON.parse(raw);
  if (!Array.isArray(entries)) throw new Error('Invalid important replies');
  for (const entry of entries) {
    if (!Array.isArray(entry) || typeof entry[0] !== 'string' || !Array.isArray(entry[1]))
      throw new Error('Invalid important turn');
    const positions = entry[1].map((value: unknown) => {
      const position = parseHistoryRowAddress(value);
      if (!position) throw new Error('Invalid important reply position');
      return position;
    });
    if (positions.length) marks.set(entry[0], positions);
  }
  return marks;
}

function report(reason: unknown) {
  toast.show({
    id: 'message.important',
    tone: 'danger',
    message: tr('Could not update important replies.'),
    details: { text: errorMessage(reason) },
  });
}

function openMarks(key: string) {
  const marks = signal<Marks | null>(null);
  let revision = 0;
  const load = () => {
    const request = ++revision;
    void Storage.getItem(key)
      .then((raw) => {
        if (request === revision) marks.set(decode(raw));
      })
      .catch(report);
  };
  load();
  const stop = Storage.on('change', (change) => {
    if (change.key == null || change.key === key) load();
  });
  const toggle = (turnKey: string, position: HistoryRowAddress) => {
    const current = marks();
    if (!current) return;
    const next = new Map(current);
    const positions = current.get(turnKey) ?? [];
    const remaining = positions.filter((item) => !sameHistoryRow(item, position));
    if (remaining.length === positions.length) remaining.push(position);
    if (remaining.length) next.set(turnKey, remaining);
    else next.delete(turnKey);
    revision++;
    marks.set(next);
    const write = next.size
      ? Storage.setItem(key, JSON.stringify([...next]))
      : Storage.removeItem(key);
    void write.catch((reason) => {
      if (marks() === next) load();
      report(reason);
    });
  };
  return {
    users: 0,
    stop,
    marks,
    toggle,
    clear() {
      revision++;
      marks.set(null);
    },
  };
}

const sessions = new Map<string, ReturnType<typeof openMarks>>();

export function useImportantReplies(rootId: string, sessionId: string) {
  const key = storageKey(rootId, sessionId);
  const state = sessions.get(key) ?? openMarks(key);
  sessions.set(key, state);
  state.users++;
  cleanup(() => {
    if (--state.users === 0) {
      state.stop();
      sessions.delete(key);
    }
  });
  return {
    ready: () => state.marks() !== null,
    any: () => Boolean(state.marks()?.size),
    latest: (turnKey: string) => state.marks()?.get(turnKey)?.at(-1),
    has: (turnKey: string, position: HistoryRowAddress) =>
      state
        .marks()
        ?.get(turnKey)
        ?.some((item) => sameHistoryRow(item, position)) ?? false,
    toggle: state.toggle,
  };
}

export type ImportantReplies = ReturnType<typeof useImportantReplies>;

export function clearImportantReplies(rootId: string, sessionId: string) {
  const key = storageKey(rootId, sessionId);
  sessions.get(key)?.clear();
  void Storage.removeItem(key).catch(report);
}
