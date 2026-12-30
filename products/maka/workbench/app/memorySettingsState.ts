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

import { signal } from 'nsh';
import type { Host, Input, Output } from './host';
import { formatExpiryDate, parseExpiryDate, requestFilterChange } from './memorySettingsCore';
import { createSettingsDiscard } from './settingsDiscard';
import { settingsRejection, type SettingsOperations } from './settingsOperations';
import { createText, errorText, message } from './text';

export { formatExpiryDate, parseExpiryDate };
export type MemoryFilter = NonNullable<Input<'agent', 'memories'>['filter']>;
export type MemoryRecord = Output<'agent', 'memories'>['entries'][number];
type Page = Output<'agent', 'memories'>;
type Change = Input<'agent', 'changeMemory'>;
type Preferences = Output<'settings', 'assistantPreferences'>;

export type MemoryDraft = {
  original: MemoryRecord | null;
  content: string;
  pinned: boolean;
  expiresDate: string;
};

const pageSize = 20;

export function createMemorySettings(
  host: Host,
  operations: SettingsOperations,
  active: () => boolean,
) {
  const preferences = signal<Pick<Preferences, 'revision' | 'memory'> | null>(null);
  const loading = signal(false);
  const fetching = signal(false);
  const page = signal<Page | null>(null);
  const filter = signal<MemoryFilter>('all');
  const query = signal('');
  const offset = signal(0);
  const selected = signal<MemoryRecord | null>(null);
  const draft = signal<MemoryDraft | null>(null);
  const deleting = signal<MemoryRecord | null>(null);
  const problem = createText();

  let generation = 0;
  let requestToken = 0;
  let loadedCriteria: { filter: MemoryFilter; query: string | null } | null = null;
  let searchTimer: ReturnType<typeof setTimeout> | null = null;

  const isDirty = () => {
    const edit = draft();
    if (!edit) return false;
    return (
      edit.content !== (edit.original?.content ?? '') ||
      edit.pinned !== (edit.original?.pinned ?? false) ||
      edit.expiresDate !== formatExpiryDate(edit.original?.expiresAt)
    );
  };

  const discard = createSettingsDiscard(isDirty, () => {
    draft.set(null);
  });
  const busy = () => operations.busy();
  const loaded = () => preferences() !== null;
  const enabled = () =>
    Boolean(preferences()?.memory.enabled && preferences()?.memory.agentReadEnabled);

  const searchQuery = () => query().trim() || null;
  const matchesPage = () =>
    loadedCriteria?.filter === filter() && loadedCriteria.query === searchQuery();

  const clearPage = () => {
    loadedCriteria = null;
    selected.set(null);
    page.set(null);
    offset.set(0);
  };

  const clearSearchTimer = () => {
    if (searchTimer !== null) clearTimeout(searchTimer);
    searchTimer = null;
  };

  const cancelSearch = () => {
    clearSearchTimer();
    fetching.set(false);
    return ++requestToken;
  };

  const loadList = async (requestedOffset = offset()) => {
    clearSearchTimer();
    const nextOffset = matchesPage() ? requestedOffset : 0;
    const token = ++requestToken;
    fetching.set(true);
    problem.set('');
    try {
      const request = {
        filter: filter(),
        query: searchQuery(),
        includeExpired: true,
        offset: nextOffset,
        limit: pageSize,
      };
      let result = await host.query('agent', 'memories', request);
      if (token !== requestToken) return;
      let pageOffset = nextOffset;
      if (result.total > 0 && nextOffset >= result.total) {
        pageOffset = Math.floor((result.total - 1) / pageSize) * pageSize;
        result = await host.query('agent', 'memories', { ...request, offset: pageOffset });
        if (token !== requestToken) return;
      }
      loadedCriteria = request;
      page.set(result);
      offset.set(result.total === 0 ? 0 : pageOffset);
      const current = selected();
      if (current) {
        const refreshed = result.entries.find((item) => item.id === current.id) ?? null;
        selected.set(refreshed);
      }
    } catch (error) {
      if (token !== requestToken) return;
      if (!matchesPage()) clearPage();
      problem.set(errorText(error, 'Could not load memories.'));
    } finally {
      if (token === requestToken) fetching.set(false);
    }
  };

  const refresh = async () => {
    if (!active()) return;
    const current = ++generation;
    const token = cancelSearch();
    loading.set(true);
    problem.set('');
    try {
      const prefs = await host.query('settings', 'assistantPreferences', {});
      if (current !== generation) return;
      preferences.set({ revision: prefs.revision, memory: prefs.memory });
      if (token === requestToken) await loadList();
    } catch (error) {
      if (token === requestToken) {
        if (!matchesPage()) clearPage();
        problem.set(errorText(error, 'Could not load memory settings.'));
      }
    } finally {
      if (current === generation) loading.set(false);
    }
  };

  const toggle = () => {
    const current = preferences();
    if (!current || busy() || loading()) return;
    const next = !enabled();
    void operations.run(async () => {
      const result: Output<'settings', 'updateAssistantPreferences'> = await operations.mutate(
        'settings',
        'updateAssistantPreferences',
        {
          expectedRevision: current.revision,
          mutation: {
            kind: 'memory',
            value: { enabled: next, agentReadEnabled: next },
          },
        },
      );
      if (result.kind === 'committed') {
        preferences.set({
          revision: result.revision,
          memory: { enabled: next, agentReadEnabled: next },
        });
        return;
      }
      if (result.kind === 'revision_conflict') await refresh();
      throw settingsRejection(result);
    });
  };

  const setFilter = (next: string) => {
    requestFilterChange(filter(), next, discard.leave, (resolved) => {
      filter.set(resolved);
      draft.set(null);
      void loadList(0);
    });
  };

  const setQuery = (next: string) => {
    query.set(next);
    cancelSearch();
    problem.set('');
    searchTimer = setTimeout(() => void loadList(0), 150);
  };

  const stepPage = (forward: boolean) => {
    if (searchTimer !== null) return;
    const currentOffset = offset();
    const nextOffset = forward
      ? (page()?.nextOffset ?? currentOffset)
      : Math.max(0, currentOffset - pageSize);
    if (nextOffset === currentOffset) return;
    selected.set(null);
    void loadList(nextOffset);
  };

  const startAdd = () => {
    if (busy()) return;
    discard.leave(() => {
      selected.set(null);
      draft.set({
        original: null,
        content: '',
        pinned: filter() === 'pinned',
        expiresDate: '',
      });
    });
  };

  const startEdit = (record: MemoryRecord) => {
    if (busy()) return;
    discard.leave(() => {
      selected.set(record);
      draft.set({
        original: record,
        content: record.content,
        pinned: record.pinned,
        expiresDate: formatExpiryDate(record.expiresAt),
      });
    });
  };

  const select = (record: MemoryRecord) => {
    if (busy()) return;
    discard.leave(() => {
      draft.set(null);
      selected.set(selected()?.id === record.id ? null : record);
    });
  };

  const changeContent = (content: string) => {
    const current = draft();
    if (current) draft.set({ ...current, content });
  };

  const changePinned = (pinned: boolean) => {
    const current = draft();
    if (current) draft.set({ ...current, pinned });
  };

  const changeExpiresDate = (expiresDate: string) => {
    const current = draft();
    if (current) draft.set({ ...current, expiresDate });
  };

  const cancel = () => {
    discard.leave(() => {
      draft.set(null);
    });
  };

  const save = () => {
    const edit = draft();
    if (!edit || busy()) return;
    const trimmed = edit.content.trim();
    if (!trimmed) {
      problem.set(message('Memory content cannot be empty.'));
      return;
    }
    const parsedExpiry = parseExpiryDate(edit.expiresDate);
    if (!parsedExpiry.ok) {
      problem.set(message('Use YYYY-MM-DD for the expiration date, or leave it blank.'));
      return;
    }
    const expiryUnchanged =
      edit.original != null &&
      edit.expiresDate.trim() === formatExpiryDate(edit.original.expiresAt);
    const payload: Change = edit.original
      ? {
          kind: 'update',
          id: edit.original.id,
          content: trimmed,
          pinned: edit.pinned,
          expiresAt: expiryUnchanged ? (edit.original.expiresAt ?? null) : parsedExpiry.value,
          clearExpiresAt:
            !expiryUnchanged && parsedExpiry.value === null && edit.original.expiresAt != null,
        }
      : {
          kind: 'create',
          content: trimmed,
          pinned: edit.pinned,
          expiresAt: parsedExpiry.value,
        };
    problem.set('');
    void operations.run(async () => {
      const result: Output<'agent', 'changeMemory'> = await operations.mutate(
        'agent',
        'changeMemory',
        payload,
      );
      draft.set(null);
      if (result.kind === 'saved') {
        selected.set(result.memory);
      }
      await loadList(edit.original ? offset() : 0);
    });
  };

  const togglePin = (record: MemoryRecord) => {
    if (busy()) return;
    problem.set('');
    const payload: Change = {
      kind: 'update',
      id: record.id,
      pinned: !record.pinned,
    };
    void operations.run(async () => {
      const result: Output<'agent', 'changeMemory'> = await operations.mutate(
        'agent',
        'changeMemory',
        payload,
      );
      if (result.kind === 'saved') {
        selected.set(result.memory);
      }
      await loadList(offset());
    });
  };

  const remove = () => {
    const target = deleting();
    if (!target || busy()) return;
    deleting.set(null);
    problem.set('');
    const payload: Change = { kind: 'delete', id: target.id };
    void operations.run(async () => {
      await operations.mutate('agent', 'changeMemory', payload);
      if (selected()?.id === target.id) selected.set(null);
      if (draft()?.original?.id === target.id) draft.set(null);
      const remainingOnPage = (page()?.entries.length ?? 1) - 1;
      const nextOffset =
        remainingOnPage <= 0 && offset() >= pageSize ? offset() - pageSize : offset();
      await loadList(nextOffset);
    });
  };

  const leave = (next: () => void) => {
    if (busy()) return;
    discard.leave(() => {
      draft.set(null);
      deleting.set(null);
      next();
    });
  };

  return {
    loaded,
    loading,
    fetching,
    busy,
    enabled,
    page,
    filter,
    query,
    offset,
    pageNumber: () => Math.floor(offset() / pageSize) + 1,
    selected,
    draft,
    deleting,
    problem,
    discard,
    isDirty,
    activate: () => void refresh(),
    refresh,
    deactivate: () => {
      generation++;
      cancelSearch();
      loading.set(false);
      preferences.set(null);
      clearPage();
      draft.set(null);
      deleting.set(null);
      discard.clear();
      problem.set('');
    },
    toggle,
    setFilter,
    setQuery,
    submitSearch: () => void loadList(0),
    stepPage,
    startAdd,
    startEdit,
    select,
    changeContent,
    changePinned,
    changeExpiresDate,
    cancel,
    save,
    togglePin,
    requestDelete: (record: MemoryRecord) => {
      if (!busy()) deleting.set(record);
    },
    remove,
    navigation: () => JSON.stringify([filter(), !!draft(), discard.asking()]),
    back: () => {
      if (busy()) return false;
      if (deleting()) {
        deleting.set(null);
        return false;
      }
      if (discard.back()) return false;
      if (draft()) {
        cancel();
        return false;
      }
      return true;
    },
    leave,
    async recovered(value: unknown) {
      if (!active()) return;
      if (value && typeof value === 'object' && 'kind' in value) {
        if (value.kind === 'saved' || value.kind === 'deleted') {
          draft.set(null);
        }
      }
      await refresh();
    },
  };
}

export type MemorySettingsOwner = ReturnType<typeof createMemorySettings>;
