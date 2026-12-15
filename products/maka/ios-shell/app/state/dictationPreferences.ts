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

import type { HostStateSnapshot, SavedHostItem } from '../bridge';

type Storage = {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
  removeItem(key: string): Promise<void>;
};

type Snapshot = {
  hosts: Pick<SavedHostItem, 'rootId' | 'peerId' | 'mirrored' | 'ephemeral'>[];
  server: Pick<NonNullable<HostStateSnapshot['server']>, 'generation'> | null;
};

export function dictationStorageKey(rootId: string, peerId: string) {
  return 'maka.ios.dictation.' + rootId + '.' + peerId;
}

export function createDictationPreferences(storage: Storage) {
  const writes = new Map<string, Promise<void>>();
  const blocked = new Set<string>();
  const listeners = new Set<(key: string) => void>();

  function onClear(listener: (key: string) => void) {
    listeners.add(listener);
    return () => listeners.delete(listener);
  }

  async function read(key: string) {
    while (writes.has(key)) await writes.get(key);
    if (blocked.has(key)) return null;
    return storage.getItem(key);
  }

  function save(key: string, choice: string | null) {
    const write = (writes.get(key) ?? Promise.resolve()).then(() =>
      choice === null ? storage.removeItem(key) : storage.setItem(key, choice),
    );
    const settled = write
      .then(
        () => {
          blocked.delete(key);
        },
        () => {
          if (choice === null) blocked.add(key);
        },
      )
      .finally(() => {
        if (writes.get(key) === settled) writes.delete(key);
      });
    writes.set(key, settled);
    return write;
  }

  function clearDictationPreference(rootId: string, peerId: string) {
    const key = dictationStorageKey(rootId, peerId);
    const done = save(key, null).catch((cause) => {
      console.warn('Could not clear dictation preference', cause);
    });
    for (const listener of listeners) listener(key);
    return done;
  }

  function applySnapshot(prev: Snapshot | null, next: Snapshot) {
    if (!prev) return;
    const previous = new Map<string, string>();
    for (const { rootId, peerId, mirrored, ephemeral } of prev.hosts) {
      if (!peerId || ephemeral) continue;
      previous.set(rootId, peerId);
      if (mirrored && prev.server?.generation !== next.server?.generation)
        void clearDictationPreference(rootId, peerId);
    }
    for (const { rootId, peerId, mirrored, ephemeral } of next.hosts) {
      if (peerId && !mirrored && !ephemeral && previous.get(rootId) !== peerId)
        void clearDictationPreference(rootId, peerId);
    }
  }

  return { read, save, onClear, clearDictationPreference, applySnapshot };
}
