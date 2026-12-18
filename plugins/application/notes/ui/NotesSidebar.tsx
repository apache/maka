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

import { computed, effect, Scroll, signal, Text, View, type ViewRef } from 'nsh';
import { ContextMenu, Input, MenuItem } from 'nsh/base';
import {
  createDropSession,
  DragGhostOverlay,
} from '../../../../products/maka/workbench/app/dragDrop';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../products/maka/workbench/app/locale';
import {
  Button,
  C,
  captionTextStyle,
  floatingStyle,
  fontWeights,
  lineWidth,
  menuRowHoverStyle,
  menuRowStyle,
  radius,
  stateLayer,
  textTooltip,
  fontSizes,
} from '../../../../products/maka/workbench/app/ui';
import type { OutlineHeading } from './markdownCodec';
import {
  clearNoteFilters,
  countActiveNoteFilters,
  DEFAULT_NOTE_FILTER_STATE,
  extractNoteFilterFacets,
  filterAndSortNotes,
  formatPriorityBadge,
  hasActiveMetadataFilter,
  matchesNoteMetadataFilters,
  normalizeNoteStatus,
  normalizeNoteTag,
  prioritySortRank,
  type FilterableNote,
  type NoteFilterState,
  type NoteSortBy,
} from './noteFilters.ts';
import type { CollectionDocSummary, PersonalNote, WorkspaceMarkdownFile } from './store';

export interface NotesDocListProps {
  notes: () => readonly PersonalNote[];
  folders?: () => readonly string[];
  workspaceDocs: () => readonly WorkspaceMarkdownFile[];
  isPersonalSelected: (id: string) => boolean;
  isWorkspaceSelected: (label: string) => boolean;
  todayDate?: () => string;
  isTodaySelected?: () => boolean;
  isTasksSelected?: () => boolean;
  openTaskCount?: () => number;
  onOpenToday?: () => void;
  onOpenTasks?: () => void;
  onCreateNew: (folder?: string) => void;
  onCreateFolder?: (path: string) => Promise<void> | void;
  onDeleteFolder?: (path: string) => Promise<void> | void;
  onMoveNote?: (id: string, targetFolder: string) => Promise<void> | void;
  onMoveFolder?: (fromPath: string, targetFolder: string) => Promise<void> | void;
  onOpenPersonal: (id: string) => void;
  onOpenWorkspace: (file: WorkspaceMarkdownFile) => void;
  scrollViewport?: () => ViewRef | null;
  scrollTick?: () => number;
}

type PersonalRow =
  | {
      kind: 'folder';
      key: string;
      path: string;
      name: string;
      depth: number;
      collapsed: boolean;
      noteCount: number;
      empty: boolean;
    }
  | {
      kind: 'note';
      key: string;
      note: PersonalNote;
      depth: number;
    };

type WorkspaceRow =
  | {
      kind: 'folder';
      key: string;
      path: string;
      name: string;
      depth: number;
      collapsed: boolean;
      fileCount: number;
    }
  | {
      kind: 'file';
      key: string;
      file: WorkspaceMarkdownFile;
      depth: number;
    };

function folderOf(path: string): string {
  const slash = path.lastIndexOf('/');
  return slash > 0 ? path.slice(0, slash) : '';
}

function addAncestors(set: Set<string>, folder: string) {
  if (!folder) return;
  const parts = folder.split('/').filter(Boolean);
  for (let i = 1; i <= parts.length; i += 1) {
    set.add(parts.slice(0, i).join('/'));
  }
}

export function formatNoteStatusLabel(status: string): string {
  switch (status) {
    case 'idea':
      return tr('Idea');
    case 'draft':
      return tr('Draft');
    case 'todo':
      return tr('To Do');
    case 'active':
      return tr('Active');
    case 'in-progress':
      return tr('In Progress');
    case 'done':
      return tr('Done');
    case 'archived':
      return tr('Archived');
    default:
      return status;
  }
}

export function formatPriorityLabel(priority: string): string {
  const lower = priority.toLowerCase();
  if (lower === 'low') return tr('Low');
  if (lower === 'medium') return tr('Medium');
  if (lower === 'high') return tr('High');
  return formatPriorityBadge(priority) ?? priority;
}

function formatSortLabel(sortBy: NoteSortBy): string {
  if (sortBy === 'priority') return tr('Priority');
  if (sortBy === 'title') return tr('Title');
  return tr('Updated');
}

function buildPersonalRows(
  notes: readonly PersonalNote[],
  folders: readonly string[],
  collapsed: ReadonlySet<string>,
  filterState: NoteFilterState,
): PersonalRow[] {
  const q = filterState.query.trim().toLowerCase();
  const hasMeta = hasActiveMetadataFilter(filterState);
  const isFiltered = Boolean(q || hasMeta);
  const filteredNotes = filterAndSortNotes(notes, filterState);

  const folderSet = new Set<string>();
  if (!isFiltered) {
    for (const f of folders) addAncestors(folderSet, f);
  }
  for (const n of filteredNotes) {
    addAncestors(folderSet, folderOf(n.id));
  }
  if (q && !hasMeta) {
    for (const f of folders) {
      if (f.toLowerCase().includes(q)) addAncestors(folderSet, f);
    }
  }

  const notesByFolder = new Map<string, PersonalNote[]>();
  for (const n of filteredNotes) {
    const dir = folderOf(n.id);
    const list = notesByFolder.get(dir);
    if (list) list.push(n);
    else notesByFolder.set(dir, [n]);
  }

  const folderCounts = new Map<string, number>();
  const childFoldersByParent = new Map<string, string[]>();
  for (const f of folderSet) {
    const parent = folderOf(f);
    const list = childFoldersByParent.get(parent);
    if (list) list.push(f);
    else childFoldersByParent.set(parent, [f]);
  }
  for (const list of childFoldersByParent.values()) list.sort();

  const countSource = isFiltered ? filteredNotes : notes;
  for (const n of countSource) {
    let dir = folderOf(n.id);
    while (dir) {
      folderCounts.set(dir, (folderCounts.get(dir) ?? 0) + 1);
      dir = folderOf(dir);
    }
  }

  const rows: PersonalRow[] = [];
  const emitDir = (dir: string, depth: number) => {
    const subFolders = childFoldersByParent.get(dir) ?? [];
    for (const sub of subFolders) {
      const isCollapsed = !isFiltered && collapsed.has(sub);
      const count = folderCounts.get(sub) ?? 0;
      const hasSubFolders = (childFoldersByParent.get(sub)?.length ?? 0) > 0;
      rows.push({
        kind: 'folder',
        key: `pf:${sub}`,
        path: sub,
        name: sub.split('/').at(-1) ?? sub,
        depth,
        collapsed: isCollapsed,
        noteCount: count,
        empty: !isFiltered && count === 0 && !hasSubFolders,
      });
      if (!isCollapsed) emitDir(sub, depth + 1);
    }
    const dirNotes = notesByFolder.get(dir) ?? [];
    for (const note of dirNotes) {
      rows.push({
        kind: 'note',
        key: `pn:${note.id}`,
        note,
        depth,
      });
    }
  };
  emitDir('', 0);
  return rows;
}

function buildWorkspaceRows(
  files: readonly WorkspaceMarkdownFile[],
  toggledFolders: ReadonlySet<string>,
  defaultCollapsed: boolean,
  filterState: NoteFilterState,
): WorkspaceRow[] {
  const q = filterState.query.trim().toLowerCase();
  const hasMeta = hasActiveMetadataFilter(filterState);
  const isFiltered = Boolean(q || hasMeta);
  const filtered = files.filter((f) => {
    if (
      hasMeta &&
      !matchesNoteMetadataFilters(
        {
          status: f.rawStatus ?? null,
          priority: f.meta.priority ?? null,
          tags: f.meta.tags,
        },
        filterState,
      )
    ) {
      return false;
    }
    if (!q) return true;
    return (
      f.title.toLowerCase().includes(q) ||
      f.label.toLowerCase().includes(q) ||
      f.meta.tags.some((t) => t.toLowerCase().includes(q))
    );
  });

  const folderSet = new Set<string>();
  const filesByFolder = new Map<string, WorkspaceMarkdownFile[]>();
  const countByFolder = new Map<string, number>();

  for (const file of filtered) {
    const normalized = file.label.replace(/\\/g, '/');
    const dir = folderOf(normalized);
    addAncestors(folderSet, dir);
    const list = filesByFolder.get(dir);
    if (list) list.push(file);
    else filesByFolder.set(dir, [file]);
    let cur = dir;
    while (cur) {
      countByFolder.set(cur, (countByFolder.get(cur) ?? 0) + 1);
      cur = folderOf(cur);
    }
  }

  const childFoldersByParent = new Map<string, string[]>();
  for (const f of folderSet) {
    const parent = folderOf(f);
    const list = childFoldersByParent.get(parent);
    if (list) list.push(f);
    else childFoldersByParent.set(parent, [f]);
  }
  for (const list of childFoldersByParent.values()) list.sort();
  if (filterState.sortBy !== 'updated') {
    for (const list of filesByFolder.values()) {
      list.sort((a, b) => {
        if (filterState.sortBy === 'priority') {
          const rankDiff = prioritySortRank(a.meta.priority) - prioritySortRank(b.meta.priority);
          if (rankDiff !== 0) return rankDiff;
        }
        const cmp = a.title.localeCompare(b.title, undefined, {
          numeric: true,
          sensitivity: 'base',
        });
        return cmp !== 0 ? cmp : a.label.localeCompare(b.label);
      });
    }
  }

  const rows: WorkspaceRow[] = [];
  const emitDir = (dir: string, depth: number) => {
    const subFolders = childFoldersByParent.get(dir) ?? [];
    for (const sub of subFolders) {
      const isCollapsed =
        !isFiltered && (defaultCollapsed ? !toggledFolders.has(sub) : toggledFolders.has(sub));
      rows.push({
        kind: 'folder',
        key: `wf:${sub}`,
        path: sub,
        name: sub.split('/').at(-1) ?? sub,
        depth,
        collapsed: isCollapsed,
        fileCount: countByFolder.get(sub) ?? 0,
      });
      if (!isCollapsed) emitDir(sub, depth + 1);
    }
    const dirFiles = filesByFolder.get(dir) ?? [];
    for (const file of dirFiles) {
      rows.push({
        kind: 'file',
        key: `wn:${file.label}`,
        file,
        depth,
      });
    }
  };
  emitDir('', 0);
  return rows;
}

export function NotesDocList(props: NotesDocListProps) {
  const filterState = signal<NoteFilterState>(DEFAULT_NOTE_FILTER_STATE);
  const filtersExpanded = signal(false);
  const showAllTags = signal(false);
  const personalCollapsed = signal<ReadonlySet<string>>(new Set());
  const workspaceToggled = signal<ReadonlySet<string>>(new Set());
  const creatingFolder = signal(false);
  const folderDraft = signal('');
  let folderCancelled = false;

  const filterQuery = () => filterState().query;
  const setFilterQuery = (query: string) => filterState.set({ ...filterState(), query });
  const toggleStatusFilter = (status: string) => {
    const cur = filterState();
    filterState.set({ ...cur, status: cur.status === status ? null : status });
  };
  const togglePriorityFilter = (priority: string) => {
    const cur = filterState();
    filterState.set({ ...cur, priority: cur.priority === priority ? null : priority });
  };
  const toggleTagFilter = (tag: string) => {
    const cur = filterState();
    filterState.set({
      ...cur,
      tag: cur.tag?.toLowerCase() === tag.toLowerCase() ? null : tag,
    });
  };
  const facets = computed(() => {
    const wsAsFilterable: FilterableNote[] = props.workspaceDocs().map((f) => ({
      id: f.label,
      title: f.title,
      status: f.rawStatus ?? null,
      priority: f.meta.priority ?? null,
      tags: f.meta.tags,
      updatedAt: 0,
    }));
    return extractNoteFilterFacets([...props.notes(), ...wsAsFilterable]);
  });
  const activeMetaCount = computed(() => countActiveNoteFilters(filterState()));
  const hasFiltersAvailable = computed(() => facets().hasAnyMetadata || activeMetaCount() > 0);
  const anyFilterActive = computed(() =>
    Boolean(filterState().query.trim() || hasActiveMetadataFilter(filterState())),
  );
  const cycleSort = () => {
    const cur = filterState();
    const order: readonly NoteSortBy[] =
      facets().priorities.length > 0 ? ['updated', 'priority', 'title'] : ['updated', 'title'];
    const next = order[(order.indexOf(cur.sortBy) + 1) % order.length] ?? 'updated';
    filterState.set({ ...cur, sortBy: next });
  };
  const resetMetadataFilters = () => {
    filterState.set(clearNoteFilters(filterState(), { keepQuery: true }));
  };
  const visibleTags = computed(() => {
    const all = facets().tags;
    return showAllTags() ? all : all.slice(0, 10);
  });

  const togglePersonalFolder = (path: string) => {
    const next = new Set(personalCollapsed());
    if (next.has(path)) next.delete(path);
    else next.add(path);
    personalCollapsed.set(next);
  };

  const toggleWorkspaceFolder = (path: string) => {
    const next = new Set(workspaceToggled());
    if (next.has(path)) next.delete(path);
    else next.add(path);
    workspaceToggled.set(next);
  };

  const submitNewFolder = () => {
    const clean = folderDraft()
      .trim()
      .replace(/^\/+|\/+$/g, '');
    folderDraft.set('');
    creatingFolder.set(false);
    if (!clean || !props.onCreateFolder) return;
    void props.onCreateFolder(clean);
  };

  type NotesDragItem =
    | { kind: 'note'; id: string; title: string }
    | { kind: 'folder'; path: string; name: string };
  type NotesDropTarget = { kind: 'root' } | { kind: 'folder'; path: string; name: string };

  const allPersonalFolders = computed(() => {
    const set = new Set<string>();
    for (const f of props.folders?.() ?? []) addAncestors(set, f);
    for (const n of props.notes()) addAncestors(set, folderOf(n.id));
    return [...set].sort();
  });

  const canDropNotesItem = (item: NotesDragItem, target: NotesDropTarget): boolean => {
    if (item.kind === 'note') {
      if (!props.onMoveNote) return false;
      const currentDir = folderOf(item.id);
      if (target.kind === 'root') return currentDir !== '';
      return target.path !== currentDir;
    }
    if (!props.onMoveFolder) return false;
    const currentParent = folderOf(item.path);
    if (target.kind === 'root') return currentParent !== '';
    if (target.path === item.path || target.path === currentParent) return false;
    return !target.path.startsWith(`${item.path}/`);
  };

  const dropSession = createDropSession<NotesDragItem, NotesDropTarget>({
    canDrop: (item, target) => canDropNotesItem(item, target.data),
    onHoverDwell: (target) => {
      if (target.data.kind !== 'folder') return false;
      const path = target.data.path;
      if (!personalCollapsed().has(path)) return false;
      const next = new Set(personalCollapsed());
      next.delete(path);
      personalCollapsed.set(next);
      return true;
    },
    onDrop: (item, target) => {
      const destFolder = target.data.kind === 'root' ? '' : target.data.path;
      if (item.kind === 'note') {
        void props.onMoveNote?.(item.id, destFolder);
      } else {
        void props.onMoveFolder?.(item.path, destFolder);
      }
    },
  });

  const isDraggedNote = (id: string) => {
    const s = dropSession.state();
    return s?.item.kind === 'note' && s.item.id === id;
  };
  const isDraggedFolder = (path: string) => {
    const s = dropSession.state();
    return s?.item.kind === 'folder' && s.item.path === path;
  };
  effect(() => {
    dropSession.registerClip('scroll')(props.scrollViewport?.() ?? null);
  });
  effect(() => {
    props.scrollTick?.();
    dropSession.invalidate();
  });

  const isRootHovered = () => {
    const id = dropSession.hoveredTargetId();
    return id === 'root:header' || id === 'root:area';
  };
  const isFolderHovered = (path: string) => {
    const target = dropSession.state()?.target?.data;
    return target?.kind === 'folder' && target.path === path;
  };

  const personalRows = computed(() =>
    buildPersonalRows(props.notes(), props.folders?.() ?? [], personalCollapsed(), filterState()),
  );

  const wsDefaultCollapsed = computed(() => props.workspaceDocs().length > 20);
  const workspaceRows = computed(() =>
    buildWorkspaceRows(
      props.workspaceDocs(),
      workspaceToggled(),
      wsDefaultCollapsed(),
      filterState(),
    ),
  );
  const filteredWorkspaceCount = computed(
    () => workspaceRows().filter((r) => r.kind === 'file').length,
  );

  return (
    <View style={{ gap: 8 }}>
      <DragGhostOverlay
        active={() => {
          const s = dropSession.state();
          if (!s) return null;
          return {
            label: s.label,
            point: s.point,
            icon: dropSession.icon(),
            targetLabel: s.target?.label,
          };
        }}
      />
      <If when={Boolean(props.onOpenToday || props.onOpenTasks)}>
        <View style={{ gap: 2 }}>
          {(
            [
              props.onOpenToday
                ? {
                    icon: 'note' as const,
                    label: tr('Today'),
                    ariaLabel: tr("Open today's note"),
                    selected: () => Boolean(props.isTodaySelected?.()),
                    onPress: () => props.onOpenToday?.(),
                    trailingText: () => props.todayDate?.().slice(5) ?? '',
                    pill: false,
                  }
                : null,
              props.onOpenTasks
                ? {
                    icon: 'statusSuccess' as const,
                    label: tr('Tasks'),
                    ariaLabel: tr('Tasks'),
                    selected: () => Boolean(props.isTasksSelected?.()),
                    onPress: () => props.onOpenTasks?.(),
                    trailingText: () => {
                      const count = props.openTaskCount?.() ?? 0;
                      return count > 0 ? String(count) : '';
                    },
                    pill: true,
                  }
                : null,
            ] as const
          )
            .filter((item): item is NonNullable<typeof item> => item !== null)
            .map((item) => (
              <Button
                accessibilityLabel={item.ariaLabel}
                onPress={item.onPress}
                style={{
                  minHeight: 28,
                  paddingHorizontal: 8,
                  borderRadius: radius(6),
                  backgroundColor: item.selected() ? stateLayer('selected') : 'transparent',
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                }}
              >
                <Icon
                  name={item.icon}
                  size={13}
                  color={item.selected() ? C.accentText : C.secondary}
                />
                <Text
                  style={[
                    {
                      ...captionTextStyle,
                      color: item.selected() ? C.accentText : C.text,
                      fontWeight: item.selected() ? fontWeights.medium : fontWeights.regular,
                      flex: 1,
                    },
                    { numberOfLines: 1 },
                  ]}
                >
                  {item.label}
                </Text>
                <If when={item.trailingText().length > 0}>
                  <If
                    when={item.pill}
                    else={
                      <Text style={{ ...captionTextStyle, fontSize: 11, color: C.muted }}>
                        {item.trailingText()}
                      </Text>
                    }
                  >
                    <View
                      style={{
                        minWidth: 18,
                        height: 16,
                        paddingHorizontal: 5,
                        borderRadius: radius(999),
                        backgroundColor: item.selected() ? stateLayer('selected') : C.card,
                        alignItems: 'center',
                        justifyContent: 'center',
                      }}
                    >
                      <Text
                        style={{
                          ...captionTextStyle,
                          fontSize: 10,
                          color: item.selected() ? C.accentText : C.secondary,
                        }}
                      >
                        {item.trailingText()}
                      </Text>
                    </View>
                  </If>
                </If>
              </Button>
            ))}
        </View>
      </If>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 6,
          paddingHorizontal: 8,
          height: 28,
          borderRadius: radius(8),
          borderWidth: lineWidth(),
          borderColor: C.lineSoft,
          backgroundColor: C.card,
        }}
      >
        <Icon name="search" size={12} color={C.muted} />
        <Input
          value={filterQuery()}
          onChange={({ value }) => setFilterQuery(value)}
          placeholder={tr('Filter notes & Markdown…')}
          style={{
            ...captionTextStyle,
            flex: 1,
            minWidth: 0,
            height: 24,
            color: C.text,
          }}
        />
        <If when={filterQuery().length > 0}>
          <Button
            accessibilityLabel={tr('Clear filter')}
            onPress={() => setFilterQuery('')}
            style={{ width: 18, height: 18, alignItems: 'center', justifyContent: 'center' }}
          >
            <Icon name="close" size={11} color={C.muted} />
          </Button>
        </If>
      </View>

      <If when={hasFiltersAvailable()}>
        <View style={{ gap: 6 }}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 6,
              paddingHorizontal: 2,
            }}
          >
            <Button
              accessibilityLabel={tr('Filters')}
              onPress={() => filtersExpanded.set(!filtersExpanded())}
              style={{
                height: 22,
                paddingHorizontal: 6,
                borderRadius: radius(6),
                backgroundColor:
                  filtersExpanded() || activeMetaCount() > 0
                    ? stateLayer('selected')
                    : 'transparent',
                flexDirection: 'row',
                alignItems: 'center',
                gap: 4,
              }}
            >
              <Icon
                name={filtersExpanded() ? 'down' : 'right'}
                size={10}
                color={activeMetaCount() > 0 ? C.accentText : C.muted}
              />
              <Text
                style={{
                  ...captionTextStyle,
                  color: activeMetaCount() > 0 ? C.accentText : C.secondary,
                }}
              >
                {tr('Filters')}
              </Text>
              <If when={activeMetaCount() > 0}>
                <Text
                  style={{
                    ...captionTextStyle,
                    color: C.accentText,
                    fontWeight: fontWeights.medium,
                  }}
                >
                  {activeMetaCount()}
                </Text>
              </If>
            </Button>

            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
              <If when={activeMetaCount() > 0 || filterState().sortBy !== 'updated'}>
                <Button
                  accessibilityLabel={tr('Clear filters')}
                  onPress={resetMetadataFilters}
                  style={{
                    height: 22,
                    paddingHorizontal: 6,
                    borderRadius: radius(6),
                    justifyContent: 'center',
                  }}
                >
                  <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Reset')}</Text>
                </Button>
              </If>
              <Button
                accessibilityLabel={tr('Sort')}
                tooltip={textTooltip(() => tr('Sort'))}
                onPress={cycleSort}
                style={{
                  height: 22,
                  paddingHorizontal: 6,
                  borderRadius: radius(6),
                  backgroundColor:
                    filterState().sortBy !== 'updated' ? stateLayer('selected') : 'transparent',
                  justifyContent: 'center',
                }}
              >
                <Text
                  style={{
                    ...captionTextStyle,
                    color: filterState().sortBy !== 'updated' ? C.accentText : C.muted,
                  }}
                >
                  {formatSortLabel(filterState().sortBy)}
                </Text>
              </Button>
            </View>
          </View>

          <If when={filtersExpanded()}>
            <View
              style={{
                padding: 8,
                gap: 8,
                borderRadius: radius(8),
                borderWidth: lineWidth(),
                borderColor: C.lineSoft,
                backgroundColor: C.card,
              }}
            >
              <If when={facets().statuses.length > 0}>
                <View style={{ gap: 4 }}>
                  <Text style={{ fontSize: fontSizes.caption, lineHeight: 16, color: C.muted }}>
                    {tr('Status')}
                  </Text>
                  <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4 }}>
                    <Each of={facets().statuses} key={(opt) => opt.value}>
                      {(opt) => {
                        const active = () => filterState().status === opt().value;
                        return (
                          <Button
                            accessibilityLabel={formatNoteStatusLabel(opt().value)}
                            onPress={() => toggleStatusFilter(opt().value)}
                            style={{
                              height: 22,
                              paddingHorizontal: 7,
                              borderRadius: radius(6),
                              borderWidth: lineWidth(),
                              borderColor: active() ? C.accent : C.lineSoft,
                              backgroundColor: active() ? stateLayer('selected') : 'transparent',
                              flexDirection: 'row',
                              alignItems: 'center',
                              gap: 4,
                            }}
                          >
                            <Text
                              style={{
                                ...captionTextStyle,
                                color: active() ? C.accentText : C.secondary,
                              }}
                            >
                              {formatNoteStatusLabel(opt().value)}
                            </Text>
                            <Text
                              style={{
                                fontSize: fontSizes.caption,
                                lineHeight: 16,
                                color: C.muted,
                              }}
                            >
                              {opt().count}
                            </Text>
                          </Button>
                        );
                      }}
                    </Each>
                  </View>
                </View>
              </If>

              <If when={facets().priorities.length > 0}>
                <View style={{ gap: 4 }}>
                  <Text style={{ fontSize: fontSizes.caption, lineHeight: 16, color: C.muted }}>
                    {tr('Priority')}
                  </Text>
                  <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4 }}>
                    <Each of={facets().priorities} key={(opt) => opt.value}>
                      {(opt) => {
                        const active = () => filterState().priority === opt().value;
                        return (
                          <Button
                            accessibilityLabel={formatPriorityLabel(opt().value)}
                            onPress={() => togglePriorityFilter(opt().value)}
                            style={{
                              height: 22,
                              paddingHorizontal: 7,
                              borderRadius: radius(6),
                              borderWidth: lineWidth(),
                              borderColor: active() ? C.accent : C.lineSoft,
                              backgroundColor: active() ? stateLayer('selected') : 'transparent',
                              flexDirection: 'row',
                              alignItems: 'center',
                              gap: 4,
                            }}
                          >
                            <Text
                              style={{
                                ...captionTextStyle,
                                color: active() ? C.accentText : C.secondary,
                              }}
                            >
                              {formatPriorityLabel(opt().value)}
                            </Text>
                            <Text
                              style={{
                                fontSize: fontSizes.caption,
                                lineHeight: 16,
                                color: C.muted,
                              }}
                            >
                              {opt().count}
                            </Text>
                          </Button>
                        );
                      }}
                    </Each>
                  </View>
                </View>
              </If>

              <If when={facets().tags.length > 0}>
                <View style={{ gap: 4 }}>
                  <Text style={{ fontSize: fontSizes.caption, lineHeight: 16, color: C.muted }}>
                    {tr('Tags')}
                  </Text>
                  <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4 }}>
                    <Each of={visibleTags()} key={(opt) => opt.value}>
                      {(opt) => {
                        const active = () =>
                          filterState().tag?.toLowerCase() === opt().value.toLowerCase();
                        return (
                          <Button
                            accessibilityLabel={`#${opt().value}`}
                            onPress={() => toggleTagFilter(opt().value)}
                            style={{
                              height: 22,
                              paddingHorizontal: 7,
                              borderRadius: radius(6),
                              borderWidth: lineWidth(),
                              borderColor: active() ? C.accent : C.lineSoft,
                              backgroundColor: active() ? stateLayer('selected') : 'transparent',
                              flexDirection: 'row',
                              alignItems: 'center',
                              gap: 3,
                            }}
                          >
                            <Text
                              style={{
                                ...captionTextStyle,
                                color: active() ? C.accentText : C.secondary,
                              }}
                            >
                              {`#${opt().value}`}
                            </Text>
                          </Button>
                        );
                      }}
                    </Each>
                    <If when={facets().tags.length > 10}>
                      <Button
                        accessibilityLabel={showAllTags() ? tr('Show less') : tr('Show more')}
                        onPress={() => showAllTags.set(!showAllTags())}
                        style={{
                          height: 22,
                          paddingHorizontal: 6,
                          borderRadius: radius(6),
                          justifyContent: 'center',
                        }}
                      >
                        <Text style={{ ...captionTextStyle, color: C.muted }}>
                          {showAllTags() ? '−' : `+${facets().tags.length - 10}`}
                        </Text>
                      </Button>
                    </If>
                  </View>
                </View>
              </If>
            </View>
          </If>
        </View>
      </If>

      <View
        ref={dropSession.registerTarget(
          'root:area',
          { kind: 'root' },
          { label: tr('Notes'), priority: 0, clip: 'scroll' },
        )}
        style={{ gap: 2 }}
      >
        <View
          ref={dropSession.registerTarget(
            'root:header',
            { kind: 'root' },
            { label: tr('Notes'), priority: 5, clip: 'scroll' },
          )}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            paddingHorizontal: 8,
            paddingVertical: 4,
            borderRadius: radius(8),
            borderWidth: lineWidth(),
            borderColor: isRootHovered() ? C.accent : 'transparent',
            backgroundColor: isRootHovered() ? stateLayer('selected') : 'transparent',
          }}
        >
          <Text
            style={{
              ...captionTextStyle,
              color: isRootHovered() ? C.accentText : C.muted,
              fontWeight: fontWeights.medium,
            }}
          >
            {tr('Notes')}
          </Text>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2 }}>
            <If when={Boolean(props.onCreateFolder)}>
              <Button
                focusable={false}
                accessibilityLabel={tr('New folder')}
                onPress={() => {
                  folderCancelled = false;
                  creatingFolder.set(!creatingFolder());
                }}
                style={{
                  width: 24,
                  height: 24,
                  borderRadius: radius(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="folder" size={13} color={C.secondary} />
              </Button>
            </If>
            <Button
              accessibilityLabel={tr('New note')}
              onPress={() => props.onCreateNew()}
              style={{
                width: 24,
                height: 24,
                borderRadius: radius(6),
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon name="plus" size={13} color={C.secondary} />
            </Button>
          </View>
        </View>

        <If when={creatingFolder()}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 4,
              paddingHorizontal: 8,
              paddingVertical: 4,
            }}
          >
            <Input
              value={folderDraft()}
              onChange={({ value }) => folderDraft.set(value)}
              onSubmit={submitNewFolder}
              onBlur={() => {
                if (folderCancelled) {
                  folderCancelled = false;
                  return;
                }
                if (folderDraft().trim()) submitNewFolder();
                else creatingFolder.set(false);
              }}
              onKeyPress={({ key }) => {
                if (key === 'Escape') {
                  folderCancelled = true;
                  folderDraft.set('');
                  creatingFolder.set(false);
                }
              }}
              placeholder={tr('Folder name (e.g. specs/design)')}
              autoFocus
              style={{
                ...captionTextStyle,
                flex: 1,
                minWidth: 0,
                height: 26,
                paddingHorizontal: 8,
                borderRadius: radius(6),
                borderWidth: lineWidth(),
                borderColor: C.accent,
                color: C.text,
              }}
            />
            <Button
              focusable={false}
              accessibilityLabel={tr('Create folder')}
              onPress={submitNewFolder}
              style={{
                width: 24,
                height: 24,
                borderRadius: radius(6),
                alignItems: 'center',
                justifyContent: 'center',
                backgroundColor: stateLayer('selected'),
              }}
            >
              <Icon name="check" size={12} color={C.accentText} />
            </Button>
          </View>
        </If>

        <Each of={personalRows()} key={(r) => r.key}>
          {(row) => {
            if (row().kind === 'folder') {
              const folderRow = () => row() as Extract<PersonalRow, { kind: 'folder' }>;
              const hovered = () => isFolderHovered(folderRow().path);
              const dragged = () => isDraggedFolder(folderRow().path);
              const folderDragHandlers = dropSession.draggableProps(
                () => ({
                  kind: 'folder' as const,
                  path: folderRow().path,
                  name: folderRow().name,
                }),
                () => ({
                  label: folderRow().name,
                  icon: 'folder' as const,
                  disabled: !props.onMoveFolder,
                }),
              );
              return (
                <View
                  ref={dropSession.registerTarget(
                    `folder:${folderRow().path}`,
                    { kind: 'folder', path: folderRow().path, name: folderRow().name },
                    { label: folderRow().name, priority: 10, clip: 'scroll' },
                  )}
                  style={{
                    minHeight: 28,
                    paddingLeft: 6 + folderRow().depth * 14,
                    paddingRight: 4,
                    borderRadius: radius(8),
                    borderWidth: lineWidth(),
                    borderColor: hovered() ? C.accent : 'transparent',
                    backgroundColor: hovered() ? stateLayer('selected') : 'transparent',
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 4,
                    opacity: dragged() ? 0.35 : 1,
                  }}
                >
                  <View
                    {...folderDragHandlers}
                    style={{
                      flex: 1,
                      minWidth: 0,
                      flexDirection: 'row',
                      alignItems: 'center',
                    }}
                  >
                    <Button
                      accessibilityLabel={folderRow().path}
                      onPress={() => togglePersonalFolder(folderRow().path)}
                      style={{
                        flex: 1,
                        minWidth: 0,
                        minHeight: 26,
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 5,
                        cursor: props.onMoveFolder ? (dragged() ? 'grabbing' : 'grab') : 'pointer',
                      }}
                    >
                      <Icon
                        name={folderRow().collapsed ? 'right' : 'down'}
                        size={11}
                        color={hovered() ? C.accentText : C.muted}
                      />
                      <Icon
                        name={folderRow().collapsed ? 'folder' : 'folderOpen'}
                        size={13}
                        color={hovered() ? C.accentText : C.secondary}
                      />
                      <Text
                        style={[
                          {
                            ...captionTextStyle,
                            color: hovered() ? C.accentText : C.text,
                            fontWeight: fontWeights.medium,
                            flex: 1,
                            minWidth: 0,
                          },
                          { numberOfLines: 1 },
                        ]}
                      >
                        {folderRow().name}
                      </Text>
                      <If when={folderRow().noteCount > 0}>
                        <Text style={{ ...captionTextStyle, color: C.muted }}>
                          {folderRow().noteCount}
                        </Text>
                      </If>
                    </Button>
                  </View>
                  <Button
                    accessibilityLabel={tr('New note in {folder}', {
                      folder: folderRow().name,
                    })}
                    onPress={() => props.onCreateNew(folderRow().path)}
                    style={{
                      width: 22,
                      height: 22,
                      borderRadius: radius(6),
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Icon name="plus" size={11} color={C.muted} />
                  </Button>
                  <If when={folderRow().empty && Boolean(props.onDeleteFolder)}>
                    <Button
                      accessibilityLabel={tr('Delete empty folder {folder}', {
                        folder: folderRow().name,
                      })}
                      onPress={() => void props.onDeleteFolder?.(folderRow().path)}
                      style={{
                        width: 22,
                        height: 22,
                        borderRadius: radius(6),
                        alignItems: 'center',
                        justifyContent: 'center',
                      }}
                    >
                      <Icon name="trash" size={11} color={C.muted} />
                    </Button>
                  </If>
                </View>
              );
            }
            const noteRow = () => row() as Extract<PersonalRow, { kind: 'note' }>;
            const selected = () => props.isPersonalSelected(noteRow().note.id);
            const dragged = () => isDraggedNote(noteRow().note.id);
            const currentDir = () => folderOf(noteRow().note.id);
            const moveDestinations = computed(() => {
              if (!props.onMoveNote) return [] as { folder: string; label: string }[];
              const dir = currentDir();
              const out: { folder: string; label: string }[] = [];
              if (dir !== '') out.push({ folder: '', label: tr('Notes') });
              for (const f of allPersonalFolders()) {
                if (f !== dir) out.push({ folder: f, label: f });
              }
              return out;
            });
            const dragHandlers = dropSession.draggableProps(
              () => ({
                kind: 'note' as const,
                id: noteRow().note.id,
                title: noteRow().note.title,
              }),
              () => ({
                label: noteRow().note.title,
                icon: 'note' as const,
                disabled: !props.onMoveNote,
              }),
            );
            const nestedFolder = currentDir();
            const nestedFolderName = nestedFolder.split('/').at(-1) ?? nestedFolder;
            const rowView = (
              <View
                ref={
                  nestedFolder
                    ? dropSession.registerTarget(
                        `note-folder:${noteRow().note.id}`,
                        { kind: 'folder', path: nestedFolder, name: nestedFolderName },
                        { label: nestedFolderName, priority: 8, clip: 'scroll' },
                      )
                    : undefined
                }
                {...dragHandlers}
                style={{
                  borderRadius: radius(8),
                  opacity: dragged() ? 0.35 : 1,
                }}
              >
                {(() => {
                  const rowMeta = computed(() => {
                    const note = noteRow().note;
                    const status = normalizeNoteStatus(note.status);
                    const statusLabel = status ? formatNoteStatusLabel(status) : null;
                    const priorityLabel = note.priority ? formatPriorityLabel(note.priority) : null;
                    const isHighPriority = prioritySortRank(note.priority) <= 2;
                    const normalizedTags: string[] = [];
                    const seenTagKeys = new Set<string>();
                    for (const rawTag of note.tags) {
                      const clean = normalizeNoteTag(rawTag);
                      if (!clean) continue;
                      const key = clean.toLowerCase();
                      if (seenTagKeys.has(key)) continue;
                      seenTagKeys.add(key);
                      normalizedTags.push(clean);
                    }
                    const previewTags = normalizedTags.slice(0, 2);
                    const extraTags = Math.max(0, normalizedTags.length - previewTags.length);
                    const hasMeta = Boolean(statusLabel || priorityLabel || previewTags.length > 0);
                    return {
                      statusLabel,
                      priorityLabel,
                      isHighPriority,
                      previewTags,
                      extraTags,
                      hasMeta,
                    };
                  });
                  return (
                    <Button
                      accessibilityLabel={noteRow().note.title}
                      onPress={() => props.onOpenPersonal(noteRow().note.id)}
                      style={{
                        minHeight: 28,
                        paddingLeft: 8 + noteRow().depth * 14,
                        paddingRight: 8,
                        paddingVertical: rowMeta().hasMeta ? 5 : 0,
                        borderRadius: radius(8),
                        backgroundColor: selected() ? stateLayer('selected') : 'transparent',
                        flexDirection: 'column',
                        justifyContent: 'center',
                        gap: 2,
                        cursor: props.onMoveNote ? (dragged() ? 'grabbing' : 'grab') : 'pointer',
                      }}
                    >
                      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                        <Icon name="note" size={13} color={selected() ? C.accentText : C.muted} />
                        <Text
                          style={[
                            {
                              ...captionTextStyle,
                              color: selected() ? C.text : C.secondary,
                              flex: 1,
                              minWidth: 0,
                            },
                            { numberOfLines: 1 },
                          ]}
                        >
                          {noteRow().note.title}
                        </Text>
                      </View>
                      <If when={rowMeta().hasMeta}>
                        <View
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 5,
                            paddingLeft: 19,
                          }}
                        >
                          <If when={Boolean(rowMeta().statusLabel)}>
                            <Text
                              style={[
                                {
                                  fontSize: fontSizes.caption,
                                  lineHeight: 16,
                                  color: C.secondary,
                                  flexShrink: 0,
                                },
                                { numberOfLines: 1 },
                              ]}
                            >
                              {rowMeta().statusLabel!}
                            </Text>
                          </If>
                          <If when={Boolean(rowMeta().priorityLabel)}>
                            <Text
                              style={[
                                {
                                  fontSize: fontSizes.caption,
                                  lineHeight: 16,
                                  color: rowMeta().isHighPriority ? C.accentText : C.muted,
                                  fontWeight: rowMeta().isHighPriority
                                    ? fontWeights.medium
                                    : fontWeights.regular,
                                  flexShrink: 0,
                                },
                                { numberOfLines: 1 },
                              ]}
                            >
                              {rowMeta().priorityLabel!}
                            </Text>
                          </If>
                          <If when={rowMeta().previewTags.length > 0}>
                            <Text
                              style={[
                                {
                                  fontSize: fontSizes.caption,
                                  lineHeight: 16,
                                  color: C.muted,
                                  flex: 1,
                                  minWidth: 0,
                                },
                                { numberOfLines: 1 },
                              ]}
                            >
                              {rowMeta()
                                .previewTags.map((t) => `#${t}`)
                                .join(' ') +
                                (rowMeta().extraTags > 0 ? ` +${rowMeta().extraTags}` : '')}
                            </Text>
                          </If>
                        </View>
                      </If>
                    </Button>
                  );
                })()}
              </View>
            );
            return (
              <ContextMenu
                disabled={moveDestinations().length === 0}
                offset={4}
                margin={8}
                popupStyle={{ ...floatingStyle(), minWidth: 180 }}
                trigger={rowView}
              >
                <Each of={moveDestinations()} key={(d) => d.folder || '__root__'}>
                  {(dest) => (
                    <MenuItem
                      accessibilityLabel={`${tr('Move note')} → ${dest().label}`}
                      onSelect={() => void props.onMoveNote?.(noteRow().note.id, dest().folder)}
                      style={menuRowStyle()}
                      hoverStyle={menuRowHoverStyle()}
                      focusStyle={menuRowHoverStyle()}
                    >
                      <Icon
                        name={dest().folder ? 'folder' : 'note'}
                        size={13}
                        color={C.secondary}
                      />
                      <Text
                        style={[
                          { ...captionTextStyle, color: C.text, flex: 1, minWidth: 0 },
                          { numberOfLines: 1 },
                        ]}
                      >
                        {`${tr('Move note')} → ${dest().label}`}
                      </Text>
                    </MenuItem>
                  )}
                </Each>
              </ContextMenu>
            );
          }}
        </Each>

        <If
          when={personalRows().length === 0 && filteredWorkspaceCount() === 0 && anyFilterActive()}
        >
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 6,
              paddingHorizontal: 8,
              paddingVertical: 4,
            }}
          >
            <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('No matching notes')}</Text>
            <If when={activeMetaCount() > 0}>
              <Button
                accessibilityLabel={tr('Clear filters')}
                onPress={resetMetadataFilters}
                style={{
                  height: 22,
                  paddingHorizontal: 6,
                  borderRadius: radius(6),
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.accentText }}>
                  {tr('Clear filters')}
                </Text>
              </Button>
            </If>
          </View>
        </If>
      </View>

      <If
        when={
          props.workspaceDocs().length > 0 && (!anyFilterActive() || filteredWorkspaceCount() > 0)
        }
      >
        <View style={{ gap: 2 }}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              paddingHorizontal: 8,
              paddingVertical: 4,
            }}
          >
            <Text style={{ ...captionTextStyle, color: C.muted, fontWeight: fontWeights.medium }}>
              {tr('Workspace Markdown')}
            </Text>
            <Text style={{ ...captionTextStyle, color: C.muted }}>
              {anyFilterActive() ? filteredWorkspaceCount() : props.workspaceDocs().length}
            </Text>
          </View>
          <Each of={workspaceRows()} key={(r) => r.key}>
            {(row) => (
              <If
                when={row().kind === 'folder'}
                else={(() => {
                  const fileRow = () => row() as Extract<WorkspaceRow, { kind: 'file' }>;
                  const selected = () => props.isWorkspaceSelected(fileRow().file.label);
                  return (
                    <Button
                      accessibilityLabel={fileRow().file.label}
                      onPress={() => props.onOpenWorkspace(fileRow().file)}
                      style={{
                        minHeight: 28,
                        paddingLeft: 8 + fileRow().depth * 14,
                        paddingRight: 8,
                        borderRadius: radius(8),
                        backgroundColor: selected() ? stateLayer('selected') : 'transparent',
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 6,
                      }}
                    >
                      <Icon name="markdown" size={13} color={selected() ? C.accentText : C.muted} />
                      <Text
                        style={[
                          {
                            ...captionTextStyle,
                            color: selected() ? C.text : C.secondary,
                            flex: 1,
                            minWidth: 0,
                          },
                          { numberOfLines: 1 },
                        ]}
                      >
                        {fileRow().file.title}
                      </Text>
                    </Button>
                  );
                })()}
              >
                {(() => {
                  const folderRow = () => row() as Extract<WorkspaceRow, { kind: 'folder' }>;
                  return (
                    <Button
                      accessibilityLabel={folderRow().path}
                      onPress={() => toggleWorkspaceFolder(folderRow().path)}
                      style={{
                        minHeight: 26,
                        paddingLeft: 6 + folderRow().depth * 14,
                        paddingRight: 8,
                        borderRadius: radius(8),
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 5,
                      }}
                    >
                      <Icon
                        name={folderRow().collapsed ? 'right' : 'down'}
                        size={11}
                        color={C.muted}
                      />
                      <Icon
                        name={folderRow().collapsed ? 'folder' : 'folderOpen'}
                        size={13}
                        color={C.muted}
                      />
                      <Text
                        style={[
                          {
                            ...captionTextStyle,
                            color: C.secondary,
                            flex: 1,
                            minWidth: 0,
                          },
                          { numberOfLines: 1 },
                        ]}
                      >
                        {folderRow().name}
                      </Text>
                      <Text style={{ ...captionTextStyle, color: C.muted }}>
                        {folderRow().fileCount}
                      </Text>
                    </Button>
                  );
                })()}
              </If>
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}

export interface NotesFullscreenSidebarProps extends NotesDocListProps {
  outline: () => readonly OutlineHeading[];
  outgoingLinks: () => readonly string[];
  backlinks: () => readonly CollectionDocSummary[];
  onJumpToHeading: (heading: OutlineHeading) => void;
  onOpenWikiLink: (target: string) => void;
  onOpenBacklink: (item: CollectionDocSummary) => void;
}

export function NotesFullscreenSidebar(props: NotesFullscreenSidebarProps) {
  const scrollViewport = signal<ViewRef | null>(null);
  const scrollTick = signal(0);
  return (
    <View
      style={{
        width: 248,
        borderRightWidth: lineWidth(),
        borderRightColor: C.lineSoft,
        backgroundColor: C.chrome,
      }}
    >
      <Scroll
        ref={(node) => scrollViewport.set(node)}
        onScroll={() => scrollTick.set(scrollTick() + 1)}
        style={{ flex: 1 }}
        contentStyle={{ padding: 10, gap: 16 }}
      >
        <NotesDocList
          notes={props.notes}
          folders={props.folders}
          workspaceDocs={props.workspaceDocs}
          isPersonalSelected={props.isPersonalSelected}
          todayDate={props.todayDate}
          isTodaySelected={props.isTodaySelected}
          isTasksSelected={props.isTasksSelected}
          openTaskCount={props.openTaskCount}
          onOpenToday={props.onOpenToday}
          onOpenTasks={props.onOpenTasks}
          scrollViewport={scrollViewport}
          scrollTick={scrollTick}
          isWorkspaceSelected={props.isWorkspaceSelected}
          onCreateNew={props.onCreateNew}
          onCreateFolder={props.onCreateFolder}
          onDeleteFolder={props.onDeleteFolder}
          onMoveNote={props.onMoveNote}
          onMoveFolder={props.onMoveFolder}
          onOpenPersonal={props.onOpenPersonal}
          onOpenWorkspace={props.onOpenWorkspace}
        />

        <If when={props.outline().length > 0}>
          <View style={{ gap: 2 }}>
            <Text
              style={{
                ...captionTextStyle,
                color: C.muted,
                fontWeight: fontWeights.medium,
                paddingHorizontal: 8,
                paddingVertical: 4,
              }}
            >
              {tr('Outline')}
            </Text>
            <Each of={props.outline()} key={(h) => `${h.index}:${h.text}`}>
              {(heading) => (
                <Button
                  accessibilityLabel={tr('Jump to {heading}', { heading: heading().text })}
                  onPress={() => props.onJumpToHeading(heading())}
                  style={{
                    minHeight: 26,
                    paddingLeft: 8 + Math.max(0, heading().level - 1) * 10,
                    paddingRight: 8,
                    borderRadius: radius(6),
                    justifyContent: 'center',
                    alignItems: 'flex-start',
                  }}
                >
                  <Text style={[{ ...captionTextStyle, color: C.secondary }, { numberOfLines: 1 }]}>
                    {heading().text}
                  </Text>
                </Button>
              )}
            </Each>
          </View>
        </If>

        <If when={props.outgoingLinks().length > 0}>
          <View style={{ gap: 2 }}>
            <Text
              style={{
                ...captionTextStyle,
                color: C.muted,
                fontWeight: fontWeights.medium,
                paddingHorizontal: 8,
                paddingVertical: 4,
              }}
            >
              {tr('Linked Pages')}
            </Text>
            <Each of={props.outgoingLinks()} key={(target) => target}>
              {(target) => (
                <Button
                  accessibilityLabel={tr('Open linked page {title}', { title: target() })}
                  onPress={() => props.onOpenWikiLink(target())}
                  style={{
                    minHeight: 26,
                    paddingHorizontal: 8,
                    borderRadius: radius(6),
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                  }}
                >
                  <Icon name="link" size={12} color={C.accentText} />
                  <Text style={[{ ...captionTextStyle, color: C.secondary }, { numberOfLines: 1 }]}>
                    {target()}
                  </Text>
                </Button>
              )}
            </Each>
          </View>
        </If>

        <If when={props.backlinks().length > 0}>
          <View style={{ gap: 2 }}>
            <Text
              style={{
                ...captionTextStyle,
                color: C.muted,
                fontWeight: fontWeights.medium,
                paddingHorizontal: 8,
                paddingVertical: 4,
              }}
            >
              {tr('Backlinks')}
            </Text>
            <Each of={props.backlinks()} key={(item) => item.key}>
              {(item) => (
                <Button
                  accessibilityLabel={tr('Open backlink {title}', { title: item().title })}
                  onPress={() => props.onOpenBacklink(item())}
                  style={{
                    minHeight: 26,
                    paddingHorizontal: 8,
                    borderRadius: radius(6),
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                  }}
                >
                  <Icon name="note" size={12} color={C.muted} />
                  <Text style={[{ ...captionTextStyle, color: C.secondary }, { numberOfLines: 1 }]}>
                    {item().title}
                  </Text>
                </Button>
              )}
            </Each>
          </View>
        </If>
      </Scroll>
    </View>
  );
}
