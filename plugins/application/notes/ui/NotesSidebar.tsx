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

import {
  cleanup,
  computed,
  effect,
  keymap,
  Scroll,
  signal,
  Text,
  View,
  type Signal,
  type JSX,
} from 'nsh';
import { AlertDialog, ContextMenu, Input, MenuItem } from 'nsh/base';
import { createDropSession, DragGhostOverlay } from '../../../shared/ui/dragDrop';
type IconName = string;
import { tr } from '../../../shared/ui/locale';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  Tooltip,
  dropdownMotionConfig,
  lookRadius,
  proportionalLineHeight,
  resolveButtonRecipe,
  resolveDividerColor,
  resolveFloatingSurfaceStyle,
  resolveMenuRowStyle,
  resolveOpaqueLayer,
  resolveReadableToneForeground,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
  type ResolvedTheme,
  UiIcon,
  useUiOverlays,
} from '@maka-agent/ui';
import type { OutlineHeading } from './markdownCodec';
import {
  clearNoteFilters,
  countActiveNoteFilters,
  createNoteTitleComparator,
  DEFAULT_NOTE_FILTER_STATE,
  extractNoteFilterFacets,
  filterAndSortNotes,
  formatPriorityBadge,
  hasActiveMetadataFilter,
  isNotesFolderCollapsed,
  matchesNoteMetadataFilters,
  noteFilterSignature,
  revealNotesFolderPath,
  toggleFolderPath,
  normalizeNoteStatus,
  normalizeNoteTag,
  prioritySortRank,
  type FilterableNote,
  type NoteFilterState,
  type NoteSortBy,
} from './noteFilters.ts';
import type { CollectionDocSummary, PersonalNote, WorkspaceMarkdownFile } from './store';

export interface TreeEdit {
  key: string;
  initial: string;
  submit: (value: string) => Promise<unknown>;
}

export interface NotesDocListProps {
  edit: Signal<TreeEdit | null>;
  collapsed: Signal<ReadonlySet<string>>;
  notes: () => readonly PersonalNote[];
  folders: () => readonly string[];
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
  onCreateFolder: (path: string) => Promise<string>;
  onDeleteFolder: (path: string, recursive: boolean) => Promise<void>;
  onMoveNote: (id: string, targetId: string) => Promise<void>;
  onMoveFolder: (from: string, to: string) => Promise<void>;
  onRenameNote: (id: string, title: string) => Promise<void>;
  onDeleteNote: (id: string) => Promise<void>;
  onOpenPersonal: (id: string) => void;
  onOpenWorkspace: (file: WorkspaceMarkdownFile) => void;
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
      const isCollapsed = collapsed.has(sub);
      const count = folderCounts.get(sub) ?? 0;
      rows.push({
        kind: 'folder',
        key: `pf:${sub}`,
        path: sub,
        name: sub.split('/').at(-1) ?? sub,
        depth,
        collapsed: isCollapsed,
        noteCount: count,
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
  filteredCollapsed: ReadonlySet<string>,
): { rows: WorkspaceRow[]; matchedCount: number } {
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
    const compareTitles = createNoteTitleComparator();
    for (const list of filesByFolder.values()) {
      list.sort((a, b) => {
        if (filterState.sortBy === 'priority') {
          const rankDiff = prioritySortRank(a.meta.priority) - prioritySortRank(b.meta.priority);
          if (rankDiff !== 0) return rankDiff;
        }
        const cmp = compareTitles(a.title, b.title);
        return cmp !== 0 ? cmp : a.label.localeCompare(b.label);
      });
    }
  }

  const rows: WorkspaceRow[] = [];
  const emitDir = (dir: string, depth: number) => {
    const subFolders = childFoldersByParent.get(dir) ?? [];
    for (const sub of subFolders) {
      const isCollapsed = isNotesFolderCollapsed(sub, {
        filtered: isFiltered,
        defaultCollapsed,
        regular: toggledFolders,
        filteredCollapsed,
      });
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
  return { rows, matchedCount: filtered.length };
}

function joinPath(parent: string, name: string) {
  return parent ? parent + '/' + name : name;
}

async function confirmDelete(title: string) {
  const { action } = await AlertDialog.show({
    title,
    actions: [
      { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
      { id: 'delete', label: tr('Delete'), role: 'destructive' },
    ],
  });
  return action === 'delete';
}

function r(theme: ResolvedTheme, n: number) {
  return theme.terminal ? 0 : lookRadius(theme.look, n);
}

function captionText(theme: ResolvedTheme) {
  return {
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme.terminal ? 16 : 20,
  };
}

function treeAction(theme: () => ResolvedTheme, icon: IconName, label: string, select: () => void) {
  const color = () =>
    icon === 'trash'
      ? resolveSurfaceStatusForeground(theme(), 'floating', 'danger')
      : theme().surfaces.floating.foregrounds.text;
  const hoverStyle = () => ({
    backgroundColor: theme().terminal
      ? theme().colors.raised
      : theme().surfaces.floating.states.hover,
  });
  return (
    <MenuItem
      accessibilityLabel={label}
      onSelect={select}
      style={resolveMenuRowStyle(theme())}
      hoverStyle={hoverStyle()}
      focusStyle={hoverStyle()}
    >
      <UiIcon name={icon} size={13} color={color()} />
      <Text style={{ ...captionText(theme()), color: color() }}>{label}</Text>
    </MenuItem>
  );
}

export function NotesDocList(props: NotesDocListProps & { children?: JSX.Element }) {
  const overlays = useUiOverlays();
  const theme = () => useResolvedTheme();
  const fullscreen = props.children !== undefined;
  const surface = fullscreen ? ('canvas' as const) : ('floating' as const);
  const fg = () => theme().surfaces[surface].foregrounds;
  const surfStates = () => theme().surfaces[surface].states;
  const borderCol = () => resolveDividerColor(theme(), { surface });
  const selectedQuietBtn = () =>
    resolveButtonRecipe(theme(), { emphasis: 'quiet', size: 'sm', surface, selected: true });
  const selectedRowBg = () =>
    resolveOpaqueLayer(surfStates().selected, theme().surfaces[surface].background);
  const selectedHighPriorityFg = () =>
    resolveReadableToneForeground(fg().accentText, selectedRowBg(), theme());
  const selectedRowSecondaryFg = () =>
    resolveReadableToneForeground(fg().secondary, selectedRowBg(), theme());
  const selectedRowMutedFg = () =>
    resolveReadableToneForeground(fg().muted, selectedRowBg(), theme());
  const filterState = signal<NoteFilterState>(DEFAULT_NOTE_FILTER_STATE);
  const filtersExpanded = signal(false);
  const showAllTags = signal(false);
  const personalCollapsed = props.collapsed;
  const personalFilterCollapsed = signal<ReadonlySet<string>>(new Set());
  const workspaceToggled = signal<ReadonlySet<string>>(new Set());
  const workspaceFilterCollapsed = signal<ReadonlySet<string>>(new Set());
  const edit = props.edit;
  cleanup(() => edit.set(null));
  effect(() => {
    if (edit()) return keymap.bind('escape', () => edit.set(null), { when: 'always' });
  });
  const activeFilterSignature = computed(() => noteFilterSignature(filterState()));
  effect(() => {
    activeFilterSignature();
    personalFilterCollapsed.set(new Set());
    workspaceFilterCollapsed.set(new Set());
  });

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
    if (anyFilterActive()) {
      personalFilterCollapsed.set(toggleFolderPath(personalFilterCollapsed(), path));
      return;
    }
    personalCollapsed.set(toggleFolderPath(personalCollapsed(), path));
  };

  const toggleWorkspaceFolder = (path: string) => {
    if (anyFilterActive()) {
      workspaceFilterCollapsed.set(toggleFolderPath(workspaceFilterCollapsed(), path));
      return;
    }
    workspaceToggled.set(toggleFolderPath(workspaceToggled(), path));
  };

  const run = async (action: () => Promise<unknown>) => {
    try {
      await action();
    } catch (reason) {
      const message = reason instanceof Error ? reason.message : String(reason);
      overlays.toast({
        tone: 'danger',
        message: /notes_(folder_)?already_exists/.test(message)
          ? tr('This name is already in use.')
          : message,
      });
    }
  };

  const showFolder = (path: string, options?: { readonly activeViewOnly?: boolean }) => {
    const next = revealNotesFolderPath(
      {
        filtered: anyFilterActive(),
        regular: personalCollapsed(),
        filteredCollapsed: personalFilterCollapsed(),
      },
      path,
      options,
    );
    if (next.regular !== personalCollapsed()) personalCollapsed.set(next.regular);
    if (next.filteredCollapsed !== personalFilterCollapsed()) {
      personalFilterCollapsed.set(next.filteredCollapsed);
    }
  };

  const newNote = (folder: string) => {
    showFolder(folder);
    props.onCreateNew(folder);
  };
  const createFolder = (parent = '') => {
    showFolder(parent, { activeViewOnly: true });
    edit.set({
      key: 'create:' + parent,
      initial: '',
      submit: async (name) => {
        const path = await props.onCreateFolder(joinPath(parent, name));
        showFolder(path);
      },
    });
  };
  const nameInput = (depth: number) => {
    const current = edit()!;
    const draft = signal(current.initial);
    const cancel = () => {
      if (edit() === current) edit.set(null);
    };
    return (
      <View style={{ paddingLeft: 6 + depth * 14, paddingRight: 4, paddingVertical: 2 }}>
        <Input
          autoFocus
          selectTextOnFocus
          value={draft()}
          onChange={({ value }) => draft.set(value)}
          onBlur={cancel}
          onKeyPress={({ key }) => {
            if (key === 'Escape') cancel();
          }}
          submitBehavior="submit"
          onSubmit={() => {
            const name = draft().trim();
            cancel();
            if (name) void run(() => current.submit(name));
          }}
          placeholder={current.initial ? undefined : tr('Folder name (e.g. specs/design)')}
          style={{
            ...captionText(theme()),
            height: 26,
            paddingHorizontal: 8,
            borderRadius: r(theme(), 6),
            borderWidth: theme().geometry.lineWidth,
            borderColor: theme().colors.accent,
            color: fg().text,
          }}
        />
      </View>
    );
  };

  const deleteFolder = async (path: string) => {
    const prefix = path + '/';
    const count = props.notes().filter((n) => n.id.startsWith(prefix)).length;
    const recursive = count > 0 || props.folders().some((f) => f.startsWith(prefix));
    if (recursive) {
      const message =
        count === 0
          ? tr('notes.delete_subfolders_confirm', { folder: path })
          : tr('notes.delete_folder_confirm', { folder: path, count });
      if (!(await confirmDelete(message))) return;
    }
    await props.onDeleteFolder(path, recursive);
  };

  type NotesDragItem =
    | { kind: 'note'; id: string }
    | { kind: 'folder'; path: string; name: string };
  type NotesDropTarget = { kind: 'root' } | { kind: 'folder'; path: string; name: string };

  const canDropNotesItem = (item: NotesDragItem, target: NotesDropTarget): boolean => {
    if (item.kind === 'note') {
      const currentDir = folderOf(item.id);
      if (target.kind === 'root') return currentDir !== '';
      return target.path !== currentDir;
    }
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
      const targetSet = anyFilterActive() ? personalFilterCollapsed : personalCollapsed;
      if (!targetSet().has(path)) return false;
      const next = new Set(targetSet());
      next.delete(path);
      targetSet.set(next);
      return true;
    },
    onDrop: (item, target) => {
      const parent = target.data.kind === 'root' ? '' : target.data.path;
      const dest = joinPath(parent, item.kind === 'note' ? item.id.split('/').at(-1)! : item.name);
      void run(async () => {
        if (item.kind === 'note') await props.onMoveNote(item.id, dest);
        else await props.onMoveFolder(item.path, dest);
        showFolder(parent);
      });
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
  const isRootHovered = () => {
    const id = dropSession.hoveredTargetId();
    return id === 'root:header' || id === 'root:area';
  };
  const isFolderHovered = (path: string) => {
    const target = dropSession.state()?.target?.data;
    return target?.kind === 'folder' && target.path === path;
  };

  const personalRows = computed(() =>
    buildPersonalRows(
      props.notes(),
      props.folders(),
      anyFilterActive() ? personalFilterCollapsed() : personalCollapsed(),
      filterState(),
    ),
  );

  const wsDefaultCollapsed = computed(() => props.workspaceDocs().length > 20);
  const workspaceResult = computed(() =>
    buildWorkspaceRows(
      props.workspaceDocs(),
      workspaceToggled(),
      wsDefaultCollapsed(),
      filterState(),
      workspaceFilterCollapsed(),
    ),
  );
  const workspaceRows = () => workspaceResult().rows;
  const filteredWorkspaceCount = () => workspaceResult().matchedCount;

  const list = (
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
            lit: s.target?.rect,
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
                emphasis="quiet"
                surface={surface}
                size="sm"
                selected={item.selected()}
                accessibilityLabel={item.ariaLabel}
                onPress={item.onPress}
                style={{
                  minHeight: 28,
                  paddingHorizontal: 8,
                  paddingVertical: 0,
                  borderRadius: r(theme(), 6),
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'flex-start',
                  gap: 6,
                }}
              >
                <UiIcon
                  name={item.icon}
                  size={13}
                  color={item.selected() ? selectedQuietBtn().iconColor : fg().secondary}
                />
                <Text
                  style={[
                    {
                      ...captionText(theme()),
                      color: item.selected() ? selectedQuietBtn().foregroundColor : fg().text,
                      fontWeight: item.selected() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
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
                      <Text
                        style={{
                          fontSize: theme().typography.fontSizes.small,
                          lineHeight: proportionalLineHeight(
                            theme().typography.fontSizes.small,
                            theme().terminal,
                          ),
                          fontVariant: ['tabular-nums'],
                          color: fg().muted,
                        }}
                      >
                        {item.trailingText()}
                      </Text>
                    }
                  >
                    <View
                      style={{
                        minWidth: 18,
                        height: 16,
                        paddingHorizontal: 5,
                        borderRadius: r(theme(), PILL),
                        backgroundColor: item.selected() ? 'transparent' : surfStates().quiet,
                        alignItems: 'center',
                        justifyContent: 'center',
                      }}
                    >
                      <Text
                        style={{
                          fontSize: theme().typography.fontSizes.caption,
                          lineHeight: proportionalLineHeight(
                            theme().typography.fontSizes.caption,
                            theme().terminal,
                          ),
                          fontVariant: ['tabular-nums'],
                          color: item.selected()
                            ? selectedQuietBtn().foregroundColor
                            : fg().secondary,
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
          borderRadius: r(theme(), 8),
          borderWidth: theme().geometry.lineWidth,
          borderColor: borderCol(),
          backgroundColor: surfStates().quiet,
        }}
      >
        <UiIcon name="search" size={12} color={fg().muted} />
        <Input
          value={filterQuery()}
          onChange={({ value }) => setFilterQuery(value)}
          placeholder={tr('Filter notes & Markdown…')}
          style={{
            ...captionText(theme()),
            flex: 1,
            minWidth: 0,
            height: 24,
            color: fg().text,
          }}
        />
        <If when={filterQuery().length > 0}>
          <Button
            emphasis="quiet"
            surface={surface}
            size="sm"
            accessibilityLabel={tr('Clear filter')}
            onPress={() => setFilterQuery('')}
            style={{
              minHeight: 0,
              paddingHorizontal: 0,
              paddingVertical: 0,
              width: 18,
              height: 18,
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <UiIcon name="close" size={11} color={fg().muted} />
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
              emphasis="quiet"
              surface={surface}
              size="sm"
              selected={filtersExpanded() || activeMetaCount() > 0}
              accessibilityLabel={tr('Filters')}
              onPress={() => filtersExpanded.set(!filtersExpanded())}
              style={{
                minHeight: 0,
                height: 22,
                paddingHorizontal: 6,
                paddingVertical: 0,
                borderRadius: r(theme(), 6),
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'center',
                gap: 4,
              }}
            >
              <UiIcon
                name={filtersExpanded() ? 'down' : 'right'}
                size={10}
                color={activeMetaCount() > 0 ? selectedQuietBtn().iconColor : fg().muted}
              />
              <Text
                style={{
                  ...captionText(theme()),
                  color:
                    activeMetaCount() > 0 ? selectedQuietBtn().foregroundColor : fg().secondary,
                }}
              >
                {tr('Filters')}
              </Text>
              <If when={activeMetaCount() > 0}>
                <Text
                  style={{
                    ...captionText(theme()),
                    color: selectedQuietBtn().foregroundColor,
                    fontWeight: FONT_WEIGHTS.medium,
                  }}
                >
                  {activeMetaCount()}
                </Text>
              </If>
            </Button>

            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
              <If when={activeMetaCount() > 0 || filterState().sortBy !== 'updated'}>
                <Button
                  emphasis="quiet"
                  surface={surface}
                  size="sm"
                  accessibilityLabel={tr('Clear filters')}
                  onPress={resetMetadataFilters}
                  style={{
                    minHeight: 0,
                    height: 22,
                    paddingHorizontal: 6,
                    paddingVertical: 0,
                    borderRadius: r(theme(), 6),
                    justifyContent: 'center',
                  }}
                >
                  <Text style={{ ...captionText(theme()), color: fg().muted }}>{tr('Reset')}</Text>
                </Button>
              </If>
              <Button
                emphasis="quiet"
                surface={surface}
                size="sm"
                selected={filterState().sortBy !== 'updated'}
                accessibilityLabel={tr('Sort')}
                tooltip={<Tooltip content={tr('Sort')} />}
                onPress={cycleSort}
                style={{
                  minHeight: 0,
                  height: 22,
                  paddingHorizontal: 6,
                  paddingVertical: 0,
                  borderRadius: r(theme(), 6),
                  justifyContent: 'center',
                }}
              >
                <Text
                  style={{
                    ...captionText(theme()),
                    color:
                      filterState().sortBy !== 'updated'
                        ? selectedQuietBtn().foregroundColor
                        : fg().muted,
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
                borderRadius: r(theme(), 8),
                borderWidth: theme().geometry.lineWidth,
                borderColor: borderCol(),
                backgroundColor: surfStates().quiet,
              }}
            >
              <If when={facets().statuses.length > 0}>
                <View style={{ gap: 4 }}>
                  <Text style={{ fontSize: FONT_SIZES.caption, lineHeight: 16, color: fg().muted }}>
                    {tr('Status')}
                  </Text>
                  <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4 }}>
                    <Each of={facets().statuses} key={(opt) => opt.value}>
                      {(opt) => {
                        const active = () => filterState().status === opt().value;
                        return (
                          <Button
                            emphasis="quiet"
                            surface={surface}
                            size="sm"
                            selected={active()}
                            accessibilityLabel={formatNoteStatusLabel(opt().value)}
                            onPress={() => toggleStatusFilter(opt().value)}
                            style={{
                              minHeight: 0,
                              height: 22,
                              paddingHorizontal: 7,
                              paddingVertical: 0,
                              borderRadius: r(theme(), 6),
                              borderWidth: theme().geometry.lineWidth,
                              borderColor: active() ? theme().colors.accent : borderCol(),
                              flexDirection: 'row',
                              alignItems: 'center',
                              justifyContent: 'center',
                              gap: 4,
                            }}
                          >
                            <Text
                              style={{
                                ...captionText(theme()),
                                color: active()
                                  ? selectedQuietBtn().foregroundColor
                                  : fg().secondary,
                              }}
                            >
                              {formatNoteStatusLabel(opt().value)}
                            </Text>
                            <Text
                              style={{
                                fontSize: FONT_SIZES.caption,
                                lineHeight: 16,
                                color: fg().muted,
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
                  <Text style={{ fontSize: FONT_SIZES.caption, lineHeight: 16, color: fg().muted }}>
                    {tr('Priority')}
                  </Text>
                  <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4 }}>
                    <Each of={facets().priorities} key={(opt) => opt.value}>
                      {(opt) => {
                        const active = () => filterState().priority === opt().value;
                        return (
                          <Button
                            emphasis="quiet"
                            surface={surface}
                            size="sm"
                            selected={active()}
                            accessibilityLabel={formatPriorityLabel(opt().value)}
                            onPress={() => togglePriorityFilter(opt().value)}
                            style={{
                              minHeight: 0,
                              height: 22,
                              paddingHorizontal: 7,
                              paddingVertical: 0,
                              borderRadius: r(theme(), 6),
                              borderWidth: theme().geometry.lineWidth,
                              borderColor: active() ? theme().colors.accent : borderCol(),
                              flexDirection: 'row',
                              alignItems: 'center',
                              justifyContent: 'center',
                              gap: 4,
                            }}
                          >
                            <Text
                              style={{
                                ...captionText(theme()),
                                color: active()
                                  ? selectedQuietBtn().foregroundColor
                                  : fg().secondary,
                              }}
                            >
                              {formatPriorityLabel(opt().value)}
                            </Text>
                            <Text
                              style={{
                                fontSize: FONT_SIZES.caption,
                                lineHeight: 16,
                                color: fg().muted,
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
                  <Text style={{ fontSize: FONT_SIZES.caption, lineHeight: 16, color: fg().muted }}>
                    {tr('Tags')}
                  </Text>
                  <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4 }}>
                    <Each of={visibleTags()} key={(opt) => opt.value}>
                      {(opt) => {
                        const active = () =>
                          filterState().tag?.toLowerCase() === opt().value.toLowerCase();
                        return (
                          <Button
                            emphasis="quiet"
                            surface={surface}
                            size="sm"
                            selected={active()}
                            accessibilityLabel={`#${opt().value}`}
                            onPress={() => toggleTagFilter(opt().value)}
                            style={{
                              minHeight: 0,
                              height: 22,
                              paddingHorizontal: 7,
                              paddingVertical: 0,
                              borderRadius: r(theme(), 6),
                              borderWidth: theme().geometry.lineWidth,
                              borderColor: active() ? theme().colors.accent : borderCol(),
                              flexDirection: 'row',
                              alignItems: 'center',
                              justifyContent: 'center',
                              gap: 3,
                            }}
                          >
                            <Text
                              style={{
                                ...captionText(theme()),
                                color: active()
                                  ? selectedQuietBtn().foregroundColor
                                  : fg().secondary,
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
                        emphasis="quiet"
                        surface={surface}
                        size="sm"
                        accessibilityLabel={showAllTags() ? tr('Show less') : tr('Show more')}
                        onPress={() => showAllTags.set(!showAllTags())}
                        style={{
                          minHeight: 0,
                          height: 22,
                          paddingHorizontal: 6,
                          paddingVertical: 0,
                          borderRadius: r(theme(), 6),
                          justifyContent: 'center',
                        }}
                      >
                        <Text style={{ ...captionText(theme()), color: fg().muted }}>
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
        style={{ gap: 2, paddingBottom: 10 }}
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
            borderRadius: r(theme(), 8),
            borderWidth: 1.5,
            borderColor: isRootHovered() ? theme().colors.accent : 'transparent',
            backgroundColor: isRootHovered() ? surfStates().selected : 'transparent',
          }}
        >
          <Text
            style={{
              ...captionText(theme()),
              color: isRootHovered() ? fg().accentText : fg().muted,
              fontWeight: FONT_WEIGHTS.medium,
            }}
          >
            {tr('Notes')}
          </Text>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2 }}>
            <Button
              emphasis="quiet"
              surface={surface}
              size="sm"
              focusable={false}
              accessibilityLabel={tr('New folder')}
              onPress={() => createFolder()}
              style={{
                minHeight: 0,
                paddingHorizontal: 0,
                paddingVertical: 0,
                width: 24,
                height: 24,
                borderRadius: r(theme(), 6),
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <UiIcon name="folder" size={13} color={fg().secondary} />
            </Button>
            <Button
              emphasis="quiet"
              surface={surface}
              size="sm"
              accessibilityLabel={tr('New note')}
              onPress={() => props.onCreateNew()}
              style={{
                minHeight: 0,
                paddingHorizontal: 0,
                paddingVertical: 0,
                width: 24,
                height: 24,
                borderRadius: r(theme(), 6),
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <UiIcon name="plus" size={13} color={fg().secondary} />
            </Button>
          </View>
        </View>

        <If when={edit()?.key === 'create:'}>{nameInput(0)}</If>

        <Each of={personalRows()} key={(r) => r.key}>
          {(row) => {
            if (row().kind === 'folder') {
              const folderRow = () => row() as Extract<PersonalRow, { kind: 'folder' }>;
              const { path, name, key } = folderRow();
              const hovered = () => isFolderHovered(path);
              const dragged = () => isDraggedFolder(path);
              const dragHandlers = dropSession.draggableProps(
                () => ({ kind: 'folder', path, name }),
                () => ({ label: name, icon: 'folder' }),
              );
              return (
                <View>
                  <If
                    when={edit()?.key === key}
                    else={
                      <ContextMenu
                        disabled={dropSession.isDragging()}
                        offset={4}
                        {...dropdownMotionConfig(theme(), 'bottom', 'start')}
                        margin={8}
                        popupStyle={{ ...resolveFloatingSurfaceStyle(theme()), minWidth: 180 }}
                        trigger={
                          <View
                            role="button"
                            accessibilityLabel={path}
                            onPress={() => togglePersonalFolder(path)}
                            {...dragHandlers}
                            ref={dropSession.registerTarget(
                              'folder:' + path,
                              { kind: 'folder', path, name },
                              { label: name, priority: 10, clip: 'scroll' },
                            )}
                            hoverStyle={
                              hovered() ? undefined : { backgroundColor: surfStates().hover }
                            }
                            style={{
                              minHeight: 28,
                              paddingLeft: 6 + folderRow().depth * 14,
                              paddingRight: 8,
                              borderRadius: r(theme(), 8),
                              borderWidth: 1.5,
                              borderColor: hovered() ? theme().colors.accent : 'transparent',
                              backgroundColor: hovered() ? surfStates().selected : 'transparent',
                              flexDirection: 'row',
                              alignItems: 'center',
                              gap: 5,
                              opacity: dragged() ? 0.4 : 1,
                              cursor: dragged() ? 'grabbing' : 'grab',
                            }}
                          >
                            <UiIcon
                              name={folderRow().collapsed ? 'right' : 'down'}
                              size={11}
                              color={hovered() ? fg().accentText : fg().muted}
                            />
                            <UiIcon
                              name={folderRow().collapsed ? 'folder' : 'folderOpen'}
                              size={13}
                              color={hovered() ? fg().accentText : fg().secondary}
                            />
                            <Text
                              style={[
                                {
                                  ...captionText(theme()),
                                  color: hovered() ? fg().accentText : fg().text,
                                  fontWeight: FONT_WEIGHTS.medium,
                                  flex: 1,
                                  minWidth: 0,
                                },
                                { numberOfLines: 1 },
                              ]}
                            >
                              {folderRow().name}
                            </Text>
                            <If when={folderRow().noteCount > 0}>
                              <Text style={{ ...captionText(theme()), color: fg().muted }}>
                                {folderRow().noteCount}
                              </Text>
                            </If>
                          </View>
                        }
                      >
                        {treeAction(theme, 'plus', tr('New note here'), () => newNote(path))}
                        {treeAction(theme, 'folder', tr('New subfolder'), () => createFolder(path))}
                        {treeAction(theme, 'edit', tr('Rename folder'), () =>
                          edit.set({
                            key,
                            initial: name,
                            submit: async (leaf) => {
                              if (leaf === name) return;
                              if (/[/\\]/.test(leaf)) throw new Error(tr('Invalid file name.'));
                              await props.onMoveFolder(path, joinPath(folderOf(path), leaf));
                            },
                          }),
                        )}
                        {treeAction(
                          theme,
                          'trash',
                          tr('Delete folder'),
                          () => void run(() => deleteFolder(path)),
                        )}
                      </ContextMenu>
                    }
                  >
                    {nameInput(folderRow().depth)}
                  </If>
                  <If when={edit()?.key === 'create:' + path}>
                    {nameInput(folderRow().depth + 1)}
                  </If>
                </View>
              );
            }
            const noteRow = () => row() as Extract<PersonalRow, { kind: 'note' }>;
            const selected = () => props.isPersonalSelected(noteRow().note.id);
            const dragged = () => isDraggedNote(noteRow().note.id);
            const {
              key,
              note: { id },
            } = noteRow();
            const dragHandlers = dropSession.draggableProps(
              () => ({
                kind: 'note' as const,
                id: noteRow().note.id,
              }),
              () => ({
                label: noteRow().note.title,
                icon: 'note' as const,
              }),
            );
            const nestedFolder = folderOf(id);
            const nestedFolderName = nestedFolder.split('/').at(-1) ?? nestedFolder;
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
            const title = () => noteRow().note.title;
            return (
              <If
                when={edit()?.key === key}
                else={
                  <ContextMenu
                    disabled={dropSession.isDragging()}
                    offset={4}
                    {...dropdownMotionConfig(theme(), 'bottom', 'start')}
                    margin={8}
                    popupStyle={{ ...resolveFloatingSurfaceStyle(theme()), minWidth: 180 }}
                    trigger={
                      <View
                        role="button"
                        accessibilityLabel={title()}
                        onPress={() => props.onOpenPersonal(id)}
                        {...dragHandlers}
                        ref={
                          nestedFolder
                            ? dropSession.registerTarget(
                                'note-folder:' + id,
                                { kind: 'folder', path: nestedFolder, name: nestedFolderName },
                                { label: nestedFolderName, priority: 8, clip: 'scroll' },
                              )
                            : undefined
                        }
                        hoverStyle={{ backgroundColor: surfStates().hover }}
                        style={{
                          minHeight: 28,
                          paddingLeft: 8 + noteRow().depth * 14,
                          paddingRight: 8,
                          paddingVertical: rowMeta().hasMeta ? 5 : 0,
                          borderRadius: r(theme(), 8),
                          backgroundColor: selected() ? surfStates().selected : 'transparent',
                          flexDirection: 'column',
                          justifyContent: 'center',
                          gap: 2,
                          cursor: dragged() ? 'grabbing' : 'grab',
                          opacity: dragged() ? 0.4 : 1,
                        }}
                      >
                        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                          <UiIcon
                            name="note"
                            size={13}
                            color={selected() ? selectedQuietBtn().iconColor : fg().muted}
                          />
                          <Text
                            style={[
                              {
                                ...captionText(theme()),
                                color: selected() ? fg().text : fg().secondary,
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
                                    fontSize: FONT_SIZES.caption,
                                    lineHeight: 16,
                                    color: selected() ? selectedRowSecondaryFg() : fg().secondary,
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
                                    fontSize: FONT_SIZES.caption,
                                    lineHeight: 16,
                                    color: rowMeta().isHighPriority
                                      ? selected()
                                        ? selectedHighPriorityFg()
                                        : fg().accentText
                                      : selected()
                                        ? selectedRowMutedFg()
                                        : fg().muted,
                                    fontWeight: rowMeta().isHighPriority
                                      ? FONT_WEIGHTS.medium
                                      : FONT_WEIGHTS.regular,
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
                                    fontSize: FONT_SIZES.caption,
                                    lineHeight: 16,
                                    color: selected() ? selectedRowMutedFg() : fg().muted,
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
                      </View>
                    }
                  >
                    {treeAction(theme, 'edit', tr('Rename'), () =>
                      edit.set({
                        key,
                        initial: title(),
                        submit: (name) => props.onRenameNote(id, name),
                      }),
                    )}
                    {treeAction(
                      theme,
                      'plus',
                      nestedFolder ? tr('New note here') : tr('New note'),
                      () => newNote(nestedFolder),
                    )}
                    {treeAction(
                      theme,
                      'trash',
                      tr('Delete note'),
                      () =>
                        void run(async () => {
                          if (await confirmDelete(tr('Delete note “{title}”?', { title: title() })))
                            await props.onDeleteNote(id);
                        }),
                    )}
                  </ContextMenu>
                }
              >
                {nameInput(noteRow().depth)}
              </If>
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
            <Text style={{ ...captionText(theme()), color: fg().muted }}>
              {tr('No matching notes')}
            </Text>
            <If when={activeMetaCount() > 0}>
              <Button
                emphasis="quiet"
                surface={surface}
                size="sm"
                accessibilityLabel={tr('Clear filters')}
                onPress={resetMetadataFilters}
                style={{
                  minHeight: 0,
                  height: 22,
                  paddingHorizontal: 6,
                  paddingVertical: 0,
                  borderRadius: r(theme(), 6),
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...captionText(theme()), color: fg().accentText }}>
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
            <Text
              style={{
                ...captionText(theme()),
                color: fg().muted,
                fontWeight: FONT_WEIGHTS.medium,
              }}
            >
              {tr('Workspace Markdown')}
            </Text>
            <Text style={{ ...captionText(theme()), color: fg().muted }}>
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
                      emphasis="quiet"
                      surface={surface}
                      size="sm"
                      selected={selected()}
                      accessibilityLabel={fileRow().file.label}
                      onPress={() => props.onOpenWorkspace(fileRow().file)}
                      style={{
                        minHeight: 28,
                        paddingLeft: 8 + fileRow().depth * 14,
                        paddingRight: 8,
                        paddingVertical: 0,
                        borderRadius: r(theme(), 8),
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'flex-start',
                        gap: 6,
                      }}
                    >
                      <UiIcon
                        name="markdown"
                        size={13}
                        color={selected() ? selectedQuietBtn().iconColor : fg().muted}
                      />
                      <Text
                        style={[
                          {
                            ...captionText(theme()),
                            color: selected() ? fg().text : fg().secondary,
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
                      emphasis="quiet"
                      surface={surface}
                      size="sm"
                      accessibilityLabel={folderRow().path}
                      onPress={() => toggleWorkspaceFolder(folderRow().path)}
                      style={{
                        minHeight: 26,
                        paddingLeft: 6 + folderRow().depth * 14,
                        paddingRight: 8,
                        paddingVertical: 0,
                        borderRadius: r(theme(), 8),
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'flex-start',
                        gap: 5,
                      }}
                    >
                      <UiIcon
                        name={folderRow().collapsed ? 'right' : 'down'}
                        size={11}
                        color={fg().muted}
                      />
                      <UiIcon
                        name={folderRow().collapsed ? 'folder' : 'folderOpen'}
                        size={13}
                        color={fg().muted}
                      />
                      <Text
                        style={[
                          {
                            ...captionText(theme()),
                            color: fg().secondary,
                            flex: 1,
                            minWidth: 0,
                          },
                          { numberOfLines: 1 },
                        ]}
                      >
                        {folderRow().name}
                      </Text>
                      <Text style={{ ...captionText(theme()), color: fg().muted }}>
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
  return (
    <ContextMenu
      disabled={dropSession.isDragging() || !!edit()}
      offset={4}
      {...dropdownMotionConfig(theme(), 'bottom', 'start')}
      margin={8}
      style={fullscreen ? { flex: 1 } : undefined}
      popupStyle={{ ...resolveFloatingSurfaceStyle(theme()), minWidth: 170 }}
      trigger={
        <View style={fullscreen ? { flex: 1 } : undefined}>
          <Scroll
            ref={dropSession.registerClip('scroll')}
            onScroll={dropSession.invalidate}
            style={fullscreen ? { flex: 1 } : { maxHeight: 340 }}
            contentStyle={fullscreen ? { padding: 10, gap: 16 } : undefined}
          >
            {list}
            {props.children}
          </Scroll>
        </View>
      }
    >
      {treeAction(theme, 'plus', tr('New note'), () => props.onCreateNew())}
      {treeAction(theme, 'folder', tr('New folder'), () => createFolder())}
    </ContextMenu>
  );
}

export interface OutgoingLinkItem {
  readonly key: string;
  readonly target: string;
  readonly displayTitle: string;
  readonly subtitle?: string;
  readonly status: 'resolved' | 'ambiguous' | 'missing';
  readonly canCreate?: boolean;
  readonly resolvedItem?: CollectionDocSummary;
  readonly candidates?: readonly CollectionDocSummary[];
}

export interface NotesFullscreenSidebarProps extends NotesDocListProps {
  outline: () => readonly OutlineHeading[];
  outgoingLinks: () => readonly OutgoingLinkItem[];
  backlinks: () => readonly CollectionDocSummary[];
  expandedAmbiguousKey: () => string | null;
  onJumpToHeading: (heading: OutlineHeading) => void;
  onOpenOutgoingLink: (item: OutgoingLinkItem) => void;
  onSelectAmbiguousCandidate: (item: CollectionDocSummary) => void;
  onOpenBacklink: (item: CollectionDocSummary) => void;
}

export function NotesFullscreenSidebar(props: NotesFullscreenSidebarProps) {
  const theme = () => useResolvedTheme();
  const fg = () => theme().surfaces.canvas.foregrounds;

  return (
    <View
      style={{
        width: 248,
        borderRightWidth: theme().geometry.lineWidth,
        borderRightColor: resolveDividerColor(theme(), { surface: 'canvas' }),
        backgroundColor: theme().surfaces.canvas.background,
      }}
    >
      <NotesDocList {...props}>
        <If when={props.outline().length > 0}>
          <View style={{ gap: 2 }}>
            <Text
              style={{
                ...captionText(theme()),
                color: fg().muted,
                fontWeight: FONT_WEIGHTS.medium,
                paddingHorizontal: 8,
                paddingVertical: 4,
              }}
            >
              {tr('Outline')}
            </Text>
            <Each of={props.outline()} key={(h) => `${h.index}:${h.text}`}>
              {(heading) => (
                <Button
                  emphasis="quiet"
                  surface="canvas"
                  size="sm"
                  accessibilityLabel={tr('Jump to {heading}', { heading: heading().text })}
                  onPress={() => props.onJumpToHeading(heading())}
                  style={{
                    minHeight: 26,
                    paddingLeft: 8 + Math.max(0, heading().level - 1) * 10,
                    paddingRight: 8,
                    paddingVertical: 0,
                    borderRadius: r(theme(), 6),
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'flex-start',
                  }}
                >
                  <Text
                    style={[
                      { ...captionText(theme()), color: fg().secondary },
                      { numberOfLines: 1 },
                    ]}
                  >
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
                ...captionText(theme()),
                color: fg().muted,
                fontWeight: FONT_WEIGHTS.medium,
                paddingHorizontal: 8,
                paddingVertical: 4,
              }}
            >
              {tr('Linked Pages')}
            </Text>
            <Each of={props.outgoingLinks()} key={(entry) => entry.key}>
              {(entry) => (
                <View style={{ gap: 2 }}>
                  <Button
                    emphasis="quiet"
                    surface="canvas"
                    size="sm"
                    disabled={entry().status === 'missing' && entry().canCreate === false}
                    accessibilityLabel={
                      entry().status === 'missing'
                        ? entry().canCreate === false
                          ? tr('Page not found: {title}', { title: entry().displayTitle })
                          : tr('Create note')
                        : tr('Open linked page {title}', { title: entry().displayTitle })
                    }
                    onPress={() => props.onOpenOutgoingLink(entry())}
                    style={{
                      minHeight: 26,
                      paddingHorizontal: 8,
                      paddingVertical: 3,
                      borderRadius: r(theme(), 6),
                      flexDirection: 'row',
                      alignItems: 'center',
                      justifyContent: 'flex-start',
                      gap: 6,
                    }}
                  >
                    <UiIcon
                      name={
                        entry().status === 'missing'
                          ? entry().canCreate === false
                            ? 'info'
                            : 'plus'
                          : entry().status === 'ambiguous'
                            ? 'info'
                            : 'link'
                      }
                      size={12}
                      color={
                        entry().status === 'missing'
                          ? fg().muted
                          : entry().status === 'ambiguous'
                            ? resolveSurfaceStatusForeground(theme(), 'canvas', 'warning')
                            : fg().accentText
                      }
                    />
                    <View style={{ flex: 1, minWidth: 0 }}>
                      <Text
                        style={[
                          {
                            ...captionText(theme()),
                            color: entry().status === 'missing' ? fg().muted : fg().secondary,
                          },
                          { numberOfLines: 1, textOverflow: 'ellipsis' },
                        ]}
                      >
                        {entry().displayTitle}
                      </Text>
                      <If when={Boolean(entry().subtitle)}>
                        <Text
                          style={[
                            { ...captionText(theme()), color: fg().muted },
                            { numberOfLines: 1, textOverflow: 'ellipsis' },
                          ]}
                        >
                          {entry().subtitle}
                        </Text>
                      </If>
                    </View>
                  </Button>
                  <If
                    when={
                      entry().status === 'ambiguous' &&
                      props.expandedAmbiguousKey() === entry().key &&
                      (entry().candidates?.length ?? 0) > 0
                    }
                  >
                    <View style={{ paddingLeft: 20, gap: 2 }}>
                      <Each of={entry().candidates ?? []} key={(c) => c.key}>
                        {(candidate) => (
                          <Button
                            emphasis="quiet"
                            surface="canvas"
                            size="sm"
                            accessibilityLabel={tr('Open linked page {title}', {
                              title: candidate().title,
                            })}
                            onPress={() => props.onSelectAmbiguousCandidate(candidate())}
                            style={{
                              minHeight: 24,
                              paddingHorizontal: 6,
                              paddingVertical: 2,
                              borderRadius: r(theme(), 6),
                              flexDirection: 'row',
                              alignItems: 'center',
                              justifyContent: 'flex-start',
                              gap: 6,
                            }}
                          >
                            <UiIcon name="note" size={10} color={fg().accentText} />
                            <Text
                              style={[
                                { ...captionText(theme()), color: fg().secondary, flex: 1 },
                                { numberOfLines: 1, textOverflow: 'ellipsis' },
                              ]}
                            >
                              {candidate().personalId ?? candidate().subtitle}
                            </Text>
                          </Button>
                        )}
                      </Each>
                    </View>
                  </If>
                </View>
              )}
            </Each>
          </View>
        </If>

        <If when={props.backlinks().length > 0}>
          <View style={{ gap: 2 }}>
            <Text
              style={{
                ...captionText(theme()),
                color: fg().muted,
                fontWeight: FONT_WEIGHTS.medium,
                paddingHorizontal: 8,
                paddingVertical: 4,
              }}
            >
              {tr('Backlinks')}
            </Text>
            <Each of={props.backlinks()} key={(item) => item.key}>
              {(item) => (
                <Button
                  emphasis="quiet"
                  surface="canvas"
                  size="sm"
                  accessibilityLabel={tr('Open backlink {title}', { title: item().title })}
                  onPress={() => props.onOpenBacklink(item())}
                  style={{
                    minHeight: 26,
                    paddingHorizontal: 8,
                    paddingVertical: 3,
                    borderRadius: r(theme(), 6),
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'flex-start',
                    gap: 6,
                  }}
                >
                  <UiIcon name="note" size={12} color={fg().muted} />
                  <View style={{ flex: 1, minWidth: 0 }}>
                    <Text
                      style={[
                        { ...captionText(theme()), color: fg().secondary },
                        { numberOfLines: 1, textOverflow: 'ellipsis' },
                      ]}
                    >
                      {item().title}
                    </Text>
                    <If when={Boolean(item().personalId ?? item().subtitle)}>
                      <Text
                        style={[
                          { ...captionText(theme()), color: fg().muted },
                          { numberOfLines: 1, textOverflow: 'ellipsis' },
                        ]}
                      >
                        {item().personalId ?? item().subtitle}
                      </Text>
                    </If>
                  </View>
                </Button>
              )}
            </Each>
          </View>
        </If>
      </NotesDocList>
    </View>
  );
}
