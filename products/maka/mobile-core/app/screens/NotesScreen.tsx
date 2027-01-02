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
  announce,
  cleanup,
  computed,
  effect,
  fontScale,
  Image,
  keyboardFrame,
  keymap,
  List,
  platform,
  reduceMotion,
  resource,
  safeAreaInsets,
  Scroll,
  signal,
  Text,
  token,
  untracked,
  View,
  type InputRef,
  type ScrollRef,
  type Signal,
} from 'nsh';
import {
  AlertDialog,
  ContextMenu,
  Dialog,
  Input,
  MenuButton,
  NavPage,
  TextView,
  type TextViewRef,
} from 'nsh/base';
import { Share } from 'nsh-extra';
import { formatCompactTime } from '../../../../../plugins/shared/makaServer';
import { Markdown } from '../CodeBlockModal';
import { createTextCopy } from '../copyText';
import { tr } from '../locale';
import { activeHostInfo, hostById, openChatLink, showToast } from '../state/hostPool';
import {
  applyMarkdownShortcut,
  bumpNotesVersion,
  clearNoteDraft,
  extractNoteOutline,
  getNoteDraft,
  groupNotesByTime,
  isNoteDraftDirty,
  joinNoteFrontmatter,
  mutateNotes,
  normalizeNoteUriTarget,
  noteAssetId,
  noteDocument,
  noteDraftKey,
  noteFolder,
  noteImage,
  notesVersion,
  noteTitle,
  noteTitleHighlightParts,
  noteUri,
  queryNotes,
  setNoteDraft,
  splitNoteFrontmatter,
  type LocalNoteHeading,
  type MarkdownShortcutKind,
  type NoteDraft,
  type NoteOutlineHeading,
  type NotesConnection,
  type NotesTarget,
} from '../state/notes';
import { increaseContrast, spacing, type } from '../theme/tokens';
import {
  ActionButton,
  BannerNotice,
  Button,
  CatalogSearch,
  EmptyState,
  glassSurfaceStyle,
  GroupDivider,
  GroupRow,
  Icon,
  InsetGroup,
  ScreenHeader,
  SearchField,
  useLiquidGlass,
} from '../ui';
import { SheetHeader } from '../ui/SheetHeader';
import { ListSkeleton } from '../ui/Skeleton';
import { OfflineComputer } from './settings/ComputerContext';

type NoteListItem = {
  id: string;
  uri?: string;
  title: string;
  updatedAt: number;
};

type ListRow =
  | { kind: 'header'; key: string; label: string }
  | { kind: 'note'; key: string; note: NoteListItem; first: boolean; last: boolean }
  | { kind: 'footer'; key: string };

const pageSize = 40;
const footerBaseHeight = 48;

function compactBackTitle(title: string) {
  const trimmed = title.trim();
  if (trimmed.length <= 18) return trimmed;
  return trimmed.slice(0, 17).trimEnd() + '…';
}

function useNoteCopy() {
  const copy = createTextCopy();
  return (value: string) => copy(value, tr('Copied'));
}

export function NotesScreen(props: {
  target: NotesTarget;
  backLabel?: string;
  active?: () => boolean;
  onBack: () => void;
  onOpen: (id: string) => void;
  onOpenAllNotes?: () => void;
}) {
  const target = props.target;
  const isActive = () => (props.active ? props.active() : true);
  const connected = () => {
    const host = activeHostInfo(target.rootId);
    return host?.endpoints.includes('notes') ? [host.generation] : [];
  };
  const search = signal('');
  const folder = signal<string | null>(null);
  const query = signal('');
  let timer: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => clearTimeout(timer));
  const changeSearch = (value: string) => {
    search.set(value);
    clearTimeout(timer);
    const trimmed = value.trim();
    timer = setTimeout(() => query.set(trimmed), trimmed ? 300 : 0);
  };
  const backLabel = () =>
    props.backLabel?.trim() || (target.noteId ? tr('Notes') : hostById(target.rootId)?.hostName);

  if (!target.noteId) {
    return (
      <NotesListPage
        target={target}
        connected={connected}
        active={isActive}
        backLabel={backLabel}
        search={search}
        query={query}
        folder={folder}
        onChangeSearch={changeSearch}
        onBack={props.onBack}
        onOpen={props.onOpen}
      />
    );
  }

  return (
    <NoteReaderPage
      target={target}
      noteId={target.noteId}
      connected={connected}
      active={isActive}
      backLabel={backLabel}
      onBack={props.onBack}
      onOpen={props.onOpen}
      onOpenAllNotes={props.onOpenAllNotes}
    />
  );
}

function NotesListPage(props: {
  target: NotesTarget;
  connected: () => number[];
  active: () => boolean;
  backLabel: () => string | undefined;
  search: Signal<string>;
  query: Signal<string>;
  folder: Signal<string | null>;
  onChangeSearch: (value: string) => void;
  onBack: () => void;
  onOpen: (id: string) => void;
}) {
  const folders = signal<string[]>([]);
  const refreshTick = signal(0);
  const reload = () => refreshTick.update((n) => n + 1);
  const copyNoteText = useNoteCopy();
  const createKey = noteDraftKey(props.target.rootId);
  const composingNew = () => getNoteDraft(createKey);
  const startNewNote = () => {
    if (!getNoteDraft(createKey)) {
      setNoteDraft(createKey, {
        mode: 'create',
        frontmatter: '',
        initialBody: '',
        body: '',
        expectedRevision: null,
      });
    }
  };
  effect(() => {
    if (!props.active() || composingNew() || !props.connected().length) return;
    return keymap.bind('mod+n', startNewNote, { when: 'notEditing', title: tr('New note') });
  });

  const menuActions = computed(() => {
    const list = folders();
    const active = props.folder();
    const items: Array<{
      id: string;
      label: string;
      symbol?: string;
      checked?: boolean;
      folder?: boolean;
    }> = [];
    if (list.length > 0) {
      items.push({ id: 'folder:', label: tr('All notes'), checked: !active, folder: true });
      for (const name of list) {
        items.push({
          id: 'folder:' + name,
          label: name,
          checked: active === name,
          folder: true,
        });
      }
    }
    items.push({ id: 'refresh', label: tr('Refresh'), symbol: 'arrow.clockwise' });
    return items;
  });

  const selectMenu = (id: string) => {
    if (id === 'refresh') {
      reload();
      return;
    }
    if (id.startsWith('folder:')) {
      const next = id.slice('folder:'.length) || null;
      props.folder.set(next);
    }
  };

  const headerRightItems = computed(() => {
    if (composingNew() || !props.connected().length) return [];
    const folderItems = menuActions()
      .filter((item) => item.folder)
      .map((item) => ({
        label: item.label,
        checked: item.checked,
        onSelect: () => selectMenu(item.id),
      }));
    const menu = [
      ...(folderItems.length
        ? [
            { label: tr('All notes'), inline: true, submenu: folderItems },
            { type: 'separator' as const },
          ]
        : []),
      {
        label: tr('Refresh'),
        symbol: 'arrow.clockwise',
        onSelect: reload,
      },
    ];
    return [
      {
        key: 'notes-more',
        symbol: 'ellipsis.circle',
        label: tr('More'),
        menu,
      },
    ];
  });

  const nonIosTrailing = () =>
    !composingNew() && props.connected().length ? (
      <View style={{ flexDirection: 'row', alignItems: 'center' }}>
        <MenuButton
          accessibilityLabel={tr('More')}
          items={menuActions().map(({ id, label, checked }) => ({ id, label, checked }))}
          onSelect={({ id }) => selectMenu(id)}
          style={{
            minWidth: 44,
            minHeight: 44,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="more" size={20} color={token('primary')} />
        </MenuButton>
      </View>
    ) : undefined;

  const activeConn = () => {
    const gens = props.connected();
    return gens.length ? { rootId: props.target.rootId, generation: gens[0] } : null;
  };

  return (
    <If
      when={composingNew()}
      else={
        <NavPage
          title={tr('Notes')}
          headerBackTitle={tr('Notes')}
          headerLargeTitle={platform.os !== 'android'}
          headerTransparent={useLiquidGlass()}
          headerBackgroundOnScroll={useLiquidGlass()}
          headerShadowVisible={false}
          hidesBottomBarWhenPushed
          ios={{ headerRightItems: headerRightItems() }}
          headerRight={platform.os === 'android' ? nonIosTrailing() : undefined}
          header={
            <ScreenHeader
              title={tr('Notes')}
              backLabel={props.backLabel()}
              onBack={props.onBack}
              trailing={nonIosTrailing()}
            />
          }
          style={{ flex: 1 }}
        >
          <View style={{ flex: 1, backgroundColor: token('grouped-bg') }}>
            <If when={!activeHostInfo(props.target.rootId)}>
              <View style={{ flex: 1, paddingTop: 12 }}>
                <OfflineComputer rootId={props.target.rootId} />
              </View>
            </If>
            <If when={activeHostInfo(props.target.rootId) && !props.connected().length}>
              <View style={{ flex: 1, paddingTop: 12 }}>
                <EmptyState icon="file" title={tr('Connection is unavailable')} />
              </View>
            </If>
            <Each of={props.connected()} key={(generation) => generation}>
              {(generation) => (
                <NotesList
                  target={{ rootId: props.target.rootId, generation: generation() }}
                  search={props.search}
                  query={props.query}
                  folder={props.folder}
                  folders={folders}
                  refreshTick={refreshTick}
                  onReload={reload}
                  onChangeSearch={props.onChangeSearch}
                  onOpen={props.onOpen}
                  onCopy={copyNoteText}
                  onNewNote={startNewNote}
                />
              )}
            </Each>
            <If when={platform.os === 'ios'}>
              <CatalogSearchBridge search={props.search} onChange={props.onChangeSearch} />
            </If>
          </View>
        </NavPage>
      }
    >
      <NoteEditorPage
        draftKey={createKey}
        rootId={props.target.rootId}
        connection={activeConn}
        active={props.active}
        backLabel={tr('Notes')}
        onCopy={copyNoteText}
        onClose={() => clearNoteDraft(createKey)}
        onSaved={(saved) => {
          clearNoteDraft(createKey);
          bumpNotesVersion();
          reload();
          props.onOpen(saved.id);
        }}
      />
    </If>
  );
}

function CatalogSearchBridge(props: { search: Signal<string>; onChange: (value: string) => void }) {
  // UIKit owns marked text during IME composition; only seed on mount or explicit clear.
  const initialQuery = signal<string | undefined>(untracked(props.search));
  effect(() => {
    if (!props.search()) initialQuery.set('');
  });
  return (
    <CatalogSearch
      style={{ position: 'absolute', width: 0, height: 0 }}
      initialQuery={initialQuery()}
      placeholder={tr('Search notes')}
      onQuery={({ value }) => {
        if (value === props.search()) return;
        if (value) initialQuery.set(undefined);
        props.onChange(value);
      }}
    />
  );
}

function NotesList(props: {
  target: NotesConnection;
  search: Signal<string>;
  query: Signal<string>;
  folder: Signal<string | null>;
  folders: Signal<string[]>;
  refreshTick: Signal<number>;
  onReload: () => void;
  onChangeSearch: (value: string) => void;
  onOpen: (id: string) => void;
  onCopy: (text: string) => Promise<void>;
  onNewNote: () => void;
}) {
  const insets = safeAreaInsets();
  const { search, query, folder, refreshTick } = props;
  const items = signal<NoteListItem[]>([]);
  const totalMatches = signal(0);
  const truncated = signal(false);
  const hasLoaded = signal(false);
  const refreshError = signal(false);
  const loadingMore = signal(false);
  const loadMoreError = signal(false);
  const activeQuery = signal('');
  const activeFolder = signal<string | undefined>(undefined);
  let seenIds = new Set<string>();
  let pageToken = 0;

  const requestKey = computed(() => ({
    query: query(),
    folder: folder() ?? undefined,
    tick: refreshTick(),
    version: notesVersion(),
  }));

  const firstPage = resource(requestKey, async (input) => {
    const tokenId = ++pageToken;
    loadMoreError.set(false);
    loadingMore.set(false);
    refreshError.set(false);
    try {
      const result = await queryNotes(props.target, 'search', {
        query: input.query,
        ...(input.folder ? { folder: input.folder } : {}),
        limit: pageSize,
        offset: 0,
      });
      if (tokenId !== pageToken) return null;
      // Never retain or render result.notes[].matches snippets (backend scans raw frontmatter/maka-* lines).
      const mapped = result.notes.map(({ id, uri, title, updatedAt }) => ({
        id,
        uri,
        title: noteTitle(title),
        updatedAt,
      }));
      seenIds = new Set(mapped.map((n) => n.id));
      items.set(mapped);
      totalMatches.set(result.totalMatches);
      truncated.set(result.truncated);
      activeQuery.set(input.query);
      activeFolder.set(input.folder);
      // Backend returns only the selected subtree when folder is set; refresh the full list only when unfiltered.
      if (!input.folder && Array.isArray(result.folders)) props.folders.set(result.folders);
      hasLoaded.set(true);
      if (input.query) {
        announce(tr('{count} found', { count: result.totalMatches }));
      }
      return mapped;
    } catch (err) {
      if (tokenId === pageToken && hasLoaded()) {
        refreshError.set(true);
      }
      throw err;
    }
  });

  const loadMore = async () => {
    if (!truncated() || loadingMore() || loadMoreError() || refreshError() || firstPage.loading()) {
      return;
    }
    const tokenId = pageToken;
    const currentOffset = items().length;
    const reqQuery = activeQuery();
    const reqFolder = activeFolder();
    loadingMore.set(true);
    loadMoreError.set(false);
    try {
      const result = await queryNotes(props.target, 'search', {
        query: reqQuery,
        ...(reqFolder ? { folder: reqFolder } : {}),
        limit: pageSize,
        offset: currentOffset,
      });
      if (tokenId !== pageToken) return;
      const appended: NoteListItem[] = [];
      for (const hit of result.notes) {
        if (seenIds.has(hit.id)) continue;
        seenIds.add(hit.id);
        appended.push({
          id: hit.id,
          uri: hit.uri,
          title: noteTitle(hit.title),
          updatedAt: hit.updatedAt,
        });
      }
      if (appended.length > 0) {
        items.update((prev) => prev.concat(appended));
      }
      totalMatches.set(result.totalMatches);
      truncated.set(result.truncated && appended.length > 0);
      if (!reqFolder && Array.isArray(result.folders)) props.folders.set(result.folders);
    } catch {
      if (tokenId !== pageToken) return;
      loadMoreError.set(true);
    } finally {
      if (tokenId === pageToken) loadingMore.set(false);
    }
  };

  const groupedRows = computed<ListRow[]>(() => {
    const groups = groupNotesByTime(items());
    const out: ListRow[] = [];
    for (const group of groups) {
      out.push({ kind: 'header', key: 'h:' + group.key, label: group.label });
      for (const [idx, note] of group.notes.entries()) {
        out.push({
          kind: 'note',
          key: 'n:' + note.id,
          note,
          first: idx === 0,
          last: idx === group.notes.length - 1,
        });
      }
    }
    return out;
  });

  const rows = computed<ListRow[]>(() => {
    const base = groupedRows();
    if (loadingMore() || loadMoreError()) {
      return base.concat({ kind: 'footer', key: 'footer' });
    }
    return base;
  });

  const footerText = computed(() => {
    const count = totalMatches();
    if (activeQuery()) return tr('{count} found', { count });
    return count === 1 ? tr('1 note') : tr('{count} notes', { count });
  });

  const deleteNote = async (id: string) => {
    const { action } = await AlertDialog.show({
      title: tr('Delete this note?'),
      description: tr('This action cannot be undone.'),
      actions: [
        { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
        { id: 'delete', label: tr('Delete note'), role: 'destructive' },
      ],
    });
    if (action !== 'delete') return;
    try {
      await mutateNotes(props.target, 'delete', { id });
      bumpNotesVersion();
      items.update((prev) => prev.filter((n) => n.id !== id));
      totalMatches.update((c) => Math.max(0, c - 1));
      announce(tr('Delete note'));
    } catch {
      showToast(tr('Could not delete note.'));
    }
  };
  const hostName = () => hostById(props.target.rootId)?.hostName ?? '';
  const showColdSkeleton = () => !hasLoaded() && firstPage.loading();
  const showColdError = () => !hasLoaded() && firstPage.state() === 'errored';
  const showEmpty = () => hasLoaded() && items().length === 0;
  const footerHeight = () =>
    Math.max(footerBaseHeight, type.footnote.lineHeight * fontScale() + 20);
  const listBottomPadding = () => footerHeight() + insets().bottom + 12;

  return (
    <View style={{ flex: 1 }}>
      <If when={platform.os !== 'ios'}>
        <View style={{ paddingTop: 8 }}>
          <SearchField
            value={search()}
            placeholder={tr('Search notes')}
            onChange={props.onChangeSearch}
          />
        </View>
      </If>

      <If when={folder()}>
        {(active) => (
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              paddingHorizontal: spacing.pageX,
              minHeight: 44,
              gap: 8,
            }}
          >
            <View
              style={{ flexDirection: 'row', alignItems: 'center', gap: 6, flex: 1, minWidth: 0 }}
            >
              <Icon name="folder" size={14} color={token('primary')} />
              <Text
                style={{
                  ...type.subheadlineMedium,
                  color: token('foreground'),
                  flexShrink: 1,
                  numberOfLines: 1,
                  textOverflow: 'ellipsis',
                }}
              >
                {active()}
              </Text>
            </View>
            <Button
              accessibilityLabel={tr('Clear')}
              onPress={() => folder.set(null)}
              style={{ minHeight: 44, paddingHorizontal: 8, justifyContent: 'center' }}
            >
              <Text style={{ ...type.subheadlineMedium, color: token('primary') }}>
                {tr('Clear')}
              </Text>
            </Button>
          </View>
        )}
      </If>

      <If when={refreshError()}>
        <View style={{ paddingHorizontal: spacing.pageX, paddingTop: 8 }}>
          <BannerNotice
            tone="destructive"
            title={tr('Could not load notes.')}
            actionLabel={tr('Retry')}
            onAction={props.onReload}
          />
        </View>
      </If>

      <If when={items().length === 0}>
        <Scroll
          style={{ flex: 1 }}
          keyboardDismissMode="interactive"
          keyboardShouldPersistTaps="handled"
          contentStyle={{
            paddingTop: showColdSkeleton() ? 12 : 24,
            paddingBottom: hasLoaded() ? listBottomPadding() : 0,
          }}
        >
          <If when={showColdSkeleton()}>
            <ListSkeleton />
          </If>
          <If when={showColdError()}>
            <EmptyState
              icon="file"
              title={tr('Could not load notes.')}
              actionTitle={tr('Retry')}
              onAction={props.onReload}
            />
          </If>
          <If when={showEmpty() && activeQuery()}>
            <EmptyState
              icon="search"
              title={tr('No notes matching “{query}”', { query: activeQuery() })}
              actionTitle={tr('Clear search')}
              onAction={() => props.onChangeSearch('')}
            />
          </If>
          <If when={showEmpty() && !activeQuery() && folder()}>
            <EmptyState
              icon="folder"
              title={tr('No notes in this folder')}
              actionTitle={tr('All notes')}
              onAction={() => folder.set(null)}
            />
          </If>
          <If when={showEmpty() && !activeQuery() && !folder()}>
            <EmptyState
              icon="file"
              title={
                hostName()
                  ? tr('No notes yet on {hostName}.', { hostName: hostName() })
                  : tr('No notes')
              }
              actionTitle={tr('New note')}
              onAction={props.onNewNote}
            />
          </If>
        </Scroll>
      </If>

      <If when={hasLoaded() && items().length > 0}>
        <List
          each={rows()}
          keyExtractor={(row) => row.key}
          estimatedItemSize={60}
          keyboardDismissMode="interactive"
          keyboardShouldPersistTaps="handled"
          contentStyle={{
            paddingTop: 8,
            paddingBottom: listBottomPadding(),
          }}
          onScroll={({ offset, size, contentSize }) => {
            if (contentSize.height - (offset.y + size.height) < 200) {
              void loadMore();
            }
          }}
          style={{ flex: 1 }}
        >
          {(row) => (
            <>
              <If when={row().kind === 'header'}>
                <View
                  role="header"
                  style={{
                    paddingHorizontal: spacing.pageX + 16,
                    paddingTop: 14,
                    paddingBottom: 6,
                  }}
                >
                  <Text
                    style={{
                      ...type.subheadlineMedium,
                      color: token('muted-foreground'),
                    }}
                  >
                    {(row() as { label: string }).label}
                  </Text>
                </View>
              </If>
              <If when={row().kind === 'note'}>
                <NoteListRow
                  note={() => (row() as { kind: 'note'; note: NoteListItem }).note}
                  query={activeQuery}
                  first={() => (row() as { kind: 'note'; first: boolean }).first}
                  last={() => (row() as { kind: 'note'; last: boolean }).last}
                  onOpen={props.onOpen}
                  onCopy={props.onCopy}
                  onDelete={(id) => void deleteNote(id)}
                />
              </If>
              <If when={row().kind === 'footer'}>
                <View
                  style={{
                    minHeight: 48,
                    alignItems: 'center',
                    justifyContent: 'center',
                    paddingHorizontal: spacing.pageX,
                    paddingVertical: 8,
                  }}
                >
                  <If when={loadingMore()}>
                    <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
                      {tr('Loading more…')}
                    </Text>
                  </If>
                  <If when={loadMoreError()}>
                    <ActionButton
                      variant="quiet"
                      compact
                      title={tr('Could not load more.') + ' ' + tr('Retry')}
                      onPress={() => {
                        loadMoreError.set(false);
                        void loadMore();
                      }}
                    />
                  </If>
                </View>
              </If>
            </>
          )}
        </List>
      </If>

      <If when={hasLoaded()}>
        <View
          style={{
            position: 'absolute',
            left: 0,
            right: 0,
            bottom: 0,
            paddingBottom: insets().bottom,
            ...glassSurfaceStyle(0),
            borderTopWidth: spacing.hairline,
            borderTopColor: token('separator'),
          }}
        >
          <View
            style={{
              minHeight: Math.max(footerBaseHeight + 8, 56),
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              paddingHorizontal: spacing.pageX,
              paddingVertical: 6,
            }}
          >
            <View style={{ width: 44, height: 44 }} />
            <Text
              style={{
                ...type.footnote,
                color: token('muted-foreground'),
                fontVariant: ['tabular-nums'],
                flex: 1,
                textAlign: 'center',
              }}
            >
              {footerText()}
            </Text>
            <If
              when={!(showEmpty() && !activeQuery() && !folder())}
              else={<View style={{ width: 44, height: 44 }} />}
            >
              <Button
                accessibilityLabel={tr('New note')}
                onPress={props.onNewNote}
                style={{
                  width: 44,
                  height: 44,
                  alignItems: 'center',
                  justifyContent: 'center',
                  ...glassSurfaceStyle(22, { interactive: true }),
                }}
              >
                <Icon name="compose" size={20} color={token('primary')} />
              </Button>
            </If>
          </View>
        </View>
      </If>
    </View>
  );
}

function NoteListRow(props: {
  note: () => NoteListItem;
  query: () => string;
  first: () => boolean;
  last: () => boolean;
  onOpen: (id: string) => void;
  onCopy: (text: string) => Promise<void>;
  onDelete: (id: string) => void;
}) {
  const folderName = () => noteFolder(props.note().id);
  const compactTime = () =>
    props.note().updatedAt ? formatCompactTime(props.note().updatedAt) : '';
  const largeType = () => fontScale() >= 1.6;
  const stackedMeta = () => fontScale() >= 1.8;
  const titleParts = () => noteTitleHighlightParts(props.note().title, props.query());
  const accessibilityLabel = () => {
    const parts = [props.note().title];
    if (compactTime()) parts.push(compactTime());
    if (folderName()) parts.push(folderName()!);
    return parts.join(', ');
  };

  const radius = spacing.groupRadius;
  const cardStyle = () => ({
    marginHorizontal: spacing.pageX,
    backgroundColor: token('surface'),
    borderTopLeftRadius: props.first() ? radius : 0,
    borderTopRightRadius: props.first() ? radius : 0,
    borderBottomLeftRadius: props.last() ? radius : 0,
    borderBottomRightRadius: props.last() ? radius : 0,
    borderCurve: 'continuous' as const,
    overflow: 'hidden' as const,
  });

  const trigger = (
    <View style={cardStyle()}>
      <Button
        accessibilityLabel={accessibilityLabel()}
        onPress={() => props.onOpen(props.note().id)}
        activeStyle={{ backgroundColor: token('row-pressed') }}
        style={{
          minHeight: 56,
          paddingHorizontal: 16,
          paddingVertical: 10,
          justifyContent: 'center',
          gap: 3,
        }}
      >
        <Text
          style={{
            ...type.headline,
            color: token('foreground'),
            numberOfLines: largeType() ? 2 : 1,
            textOverflow: 'ellipsis',
          }}
        >
          <Each of={titleParts()} key={(part, i) => `${i}:${part.match ? 1 : 0}:${part.text}`}>
            {(part) => (
              <If when={part().match} else={part().text}>
                <Text
                  style={{
                    backgroundColor: token('primary-tint'),
                    color: token('primary'),
                    fontWeight: '700',
                    textDecorationLine: 'underline',
                  }}
                >
                  {part().text}
                </Text>
              </If>
            )}
          </Each>
        </Text>
        <View
          style={{
            flexDirection: stackedMeta() ? 'column' : 'row',
            alignItems: stackedMeta() ? 'flex-start' : 'center',
            gap: stackedMeta() ? 2 : 6,
          }}
        >
          <If when={compactTime()}>
            <Text
              style={{
                ...type.subheadline,
                color: token('muted-foreground'),
                fontVariant: ['tabular-nums'],
                numberOfLines: 1,
                textOverflow: 'ellipsis',
              }}
            >
              {compactTime()}
            </Text>
          </If>
          <If when={compactTime() && folderName() && !stackedMeta()}>
            <Text style={{ ...type.subheadline, color: token('tertiary-foreground') }}>·</Text>
          </If>
          <If when={folderName()}>
            {(name) => (
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4, flexShrink: 1 }}>
                <Icon name="folder" size={12} color={token('muted-foreground')} />
                <Text
                  style={{
                    ...type.subheadline,
                    color: token('muted-foreground'),
                    flexShrink: 1,
                    numberOfLines: 1,
                    textOverflow: 'ellipsis',
                  }}
                >
                  {name()}
                </Text>
              </View>
            )}
          </If>
        </View>
      </Button>
      <If when={!props.last()}>
        <GroupDivider inset={16} />
      </If>
    </View>
  );

  return (
    <ContextMenu
      items={[
        { id: 'open', label: tr('Open'), icon: 'doc.text' },
        { id: 'copy-link', label: tr('Copy note link'), icon: 'link' },
        { id: 'delete', label: tr('Delete note…'), icon: 'trash', destructive: true },
      ]}
      onSelect={({ id }) => {
        if (id === 'open') props.onOpen(props.note().id);
        else if (id === 'copy-link') void props.onCopy(noteUri(props.note().id, props.note().uri));
        else if (id === 'delete') props.onDelete(props.note().id);
      }}
      trigger={trigger}
    />
  );
}

type Picture = { id: string; name: string };

type ReaderState = {
  uri?: string;
  title: string;
  content: string;
  revision: string | null;
  updatedAt?: number;
  isLong: boolean;
  showInlineTitle: boolean;
  document: ReturnType<typeof noteDocument>;
  localOutline: LocalNoteHeading[];
};

function NoteReaderPage(props: {
  target: NotesTarget;
  noteId: string;
  connected: () => number[];
  active: () => boolean;
  backLabel: () => string | undefined;
  onBack: () => void;
  onOpen: (id: string) => void;
  onOpenAllNotes?: () => void;
}) {
  const showNavTitle = signal(false);
  const currentUri = signal<string | undefined>(undefined);
  const currentTitle = signal(tr('Notes'));
  const currentContent = signal<string | null>(null);
  const currentRevision = signal<string | null>(null);
  const currentIsLong = signal(false);
  const reloadTick = signal(0);
  const localOutline = signal<LocalNoteHeading[]>([]);
  const remoteOutline = signal<NoteOutlineHeading[]>([]);
  const outlineOpen = signal(false);
  const backlinksOpen = signal(false);
  let jumpLocalFn: ((heading: LocalNoteHeading) => void) | null = null;
  let jumpRemoteFn: ((heading: NoteOutlineHeading) => void) | null = null;

  const resetReaderState = (preserveJumpBindings = false) => {
    showNavTitle.set(false);
    currentUri.set(undefined);
    currentTitle.set(tr('Notes'));
    currentContent.set(null);
    currentRevision.set(null);
    currentIsLong.set(false);
    localOutline.set([]);
    remoteOutline.set([]);
    outlineOpen.set(false);
    backlinksOpen.set(false);
    if (!preserveJumpBindings) {
      jumpLocalFn = null;
      jumpRemoteFn = null;
    }
  };

  const editKey = noteDraftKey(props.target.rootId, props.noteId);
  const editingDraft = () => getNoteDraft(editKey);
  const activeConn = () => {
    const gens = props.connected();
    return gens.length ? { rootId: props.target.rootId, generation: gens[0] } : null;
  };
  const canEdit = () => Boolean(activeConn()) && currentContent() !== null && !currentIsLong();
  const startEdit = () => {
    const raw = currentContent();
    if (raw === null || currentIsLong()) return;
    if (!getNoteDraft(editKey)) {
      const { frontmatter, body } = splitNoteFrontmatter(raw);
      setNoteDraft(editKey, {
        mode: 'edit',
        noteId: props.noteId,
        frontmatter,
        initialBody: body,
        body,
        expectedRevision: currentRevision(),
      });
    }
  };
  const deleteCurrent = async () => {
    const conn = activeConn();
    if (!conn) return;
    const { action } = await AlertDialog.show({
      title: tr('Delete this note?'),
      description: tr('This action cannot be undone.'),
      actions: [
        { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
        { id: 'delete', label: tr('Delete note'), role: 'destructive' },
      ],
    });
    if (action !== 'delete') return;
    try {
      await mutateNotes(conn, 'delete', { id: props.noteId });
      bumpNotesVersion();
      clearNoteDraft(editKey);
      props.onBack();
    } catch {
      showToast(tr('Could not delete note.'));
    }
  };
  effect(() => {
    if (!props.active() || editingDraft() || !canEdit()) return;
    return keymap.bind('mod+e', startEdit, { when: 'notEditing', title: tr('Edit') });
  });

  const copyNoteText = useNoteCopy();
  const hasOutline = () => localOutline().length >= 2 || remoteOutline().length >= 2;

  const menuActions = computed(() => {
    const sections: Array<{
      id: string;
      label: string;
      symbol: string;
      group: 1 | 2 | 3;
      destructive?: boolean;
      disabled?: boolean;
    }> = [];
    if (hasOutline()) {
      sections.push({ id: 'outline', label: tr('Outline'), symbol: 'list.bullet', group: 1 });
    }
    sections.push({ id: 'backlinks', label: tr('Backlinks'), symbol: 'link', group: 1 });
    if (props.onOpenAllNotes) {
      sections.push({
        id: 'all',
        label: tr('View all notes'),
        symbol: 'doc.text',
        group: 1,
      });
    }
    sections.push({
      id: 'copy-link',
      label: tr('Copy note link'),
      symbol: 'link',
      group: 2,
    });
    if (currentContent() !== null) {
      sections.push({
        id: 'copy-md',
        label: tr('Copy Markdown'),
        symbol: 'doc.on.doc',
        group: 2,
      });
      sections.push({
        id: 'share',
        label: tr('Share…'),
        symbol: 'square.and.arrow.up',
        group: 2,
      });
    }
    if (currentIsLong()) {
      sections.push({
        id: 'long-hint',
        label: tr('Long notes can only be edited on your computer.'),
        symbol: 'desktopcomputer',
        group: 3,
        disabled: true,
      });
    }
    sections.push({
      id: 'delete',
      label: tr('Delete note…'),
      symbol: 'trash',
      group: 3,
      destructive: true,
    });
    return sections;
  });

  const handleAction = (id: string) => {
    if (id === 'outline') {
      outlineOpen.set(true);
    } else if (id === 'backlinks') {
      backlinksOpen.set(true);
    } else if (id === 'all') {
      props.onOpenAllNotes?.();
    } else if (id === 'copy-link') {
      void copyNoteText(noteUri(props.noteId, currentUri()));
    } else if (id === 'copy-md') {
      const content = currentContent();
      if (content !== null) void copyNoteText(content);
    } else if (id === 'share') {
      const content = currentContent();
      if (content !== null) {
        Share.show({ text: content }).catch(() => {
          showToast(tr('Could not share link.'));
        });
      }
    } else if (id === 'delete') {
      void deleteCurrent();
    }
  };

  const headerRightItems = computed(() => {
    if (!props.connected().length) return [];
    const actions = menuActions();
    const g1 = actions
      .filter((a) => a.group === 1)
      .map((a) => ({ label: a.label, symbol: a.symbol, onSelect: () => handleAction(a.id) }));
    const g2 = actions
      .filter((a) => a.group === 2)
      .map((a) => ({ label: a.label, symbol: a.symbol, onSelect: () => handleAction(a.id) }));
    const g3 = actions
      .filter((a) => a.group === 3)
      .map((a) => ({
        label: a.label,
        symbol: a.symbol,
        destructive: a.destructive,
        disabled: a.disabled,
        onSelect: () => handleAction(a.id),
      }));
    return [
      {
        key: 'note-more',
        symbol: 'ellipsis.circle',
        label: tr('More'),
        menu: [
          ...g1,
          ...(g1.length && g2.length ? [{ type: 'separator' as const }] : []),
          ...g2,
          ...(g3.length ? [{ type: 'separator' as const }, ...g3] : []),
        ],
      },
      {
        key: 'note-edit',
        label: tr('Edit'),
        disabled: !canEdit(),
        onPress: startEdit,
      },
    ];
  });

  const nonIosTrailing = () => (
    <If when={props.connected().length > 0}>
      <View style={{ flexDirection: 'row', alignItems: 'center' }}>
        <If when={canEdit()}>
          <ActionButton
            variant="quiet"
            compact
            minHeight={44}
            title={tr('Edit')}
            onPress={startEdit}
          />
        </If>
        <MenuButton
          accessibilityLabel={tr('More')}
          items={menuActions().map(({ id, label, disabled, destructive }) => ({
            id,
            label,
            disabled,
            destructive,
          }))}
          onSelect={({ id }) => handleAction(id)}
          style={{
            minWidth: 44,
            minHeight: 44,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="more" size={20} color={token('primary')} />
        </MenuButton>
      </View>
    </If>
  );

  return (
    <If
      when={editingDraft()}
      else={
        <NavPage
          title={showNavTitle() ? currentTitle() : ''}
          headerBackTitle={compactBackTitle(currentTitle())}
          headerLargeTitle={false}
          headerTransparent={useLiquidGlass()}
          headerBackgroundOnScroll={useLiquidGlass()}
          headerShadowVisible={false}
          hidesBottomBarWhenPushed
          ios={{ headerRightItems: headerRightItems() }}
          headerRight={platform.os === 'android' ? nonIosTrailing() : undefined}
          header={
            <ScreenHeader
              title={showNavTitle() ? currentTitle() : tr('Notes')}
              backLabel={props.backLabel()}
              onBack={props.onBack}
              trailing={nonIosTrailing()}
            />
          }
          style={{ flex: 1 }}
        >
          <View style={{ flex: 1, backgroundColor: token('canvas') }}>
            <If when={!activeHostInfo(props.target.rootId)}>
              <View
                style={{
                  flex: 1,
                  paddingTop: (useLiquidGlass() ? safeAreaInsets()().top : 0) + 12,
                }}
              >
                <OfflineComputer rootId={props.target.rootId} />
              </View>
            </If>
            <If when={activeHostInfo(props.target.rootId) && !props.connected().length}>
              <View
                style={{
                  flex: 1,
                  paddingTop: (useLiquidGlass() ? safeAreaInsets()().top : 0) + 12,
                }}
              >
                <EmptyState icon="file" title={tr('Connection is unavailable')} />
              </View>
            </If>
            <Each of={props.connected()} key={(generation) => generation}>
              {(generation) => (
                <NoteReader
                  target={{ rootId: props.target.rootId, generation: generation() }}
                  id={props.noteId}
                  reloadTick={reloadTick}
                  onOpen={props.onOpen}
                  onOpenAllNotes={props.onOpenAllNotes}
                  onScrollPastTitle={(past) => showNavTitle.set(past)}
                  onReset={resetReaderState}
                  onLoaded={(info) => {
                    currentUri.set(info.uri);
                    currentTitle.set(info.title);
                    currentContent.set(info.content);
                    currentRevision.set(info.revision);
                    currentIsLong.set(info.isLong);
                    localOutline.set(info.localOutline);
                  }}
                  onRemoteOutline={(headings) => remoteOutline.set(headings)}
                  onBindJumpLocal={(fn) => {
                    jumpLocalFn = fn;
                  }}
                  onBindJumpRemote={(fn) => {
                    jumpRemoteFn = fn;
                  }}
                  onSelectLocal={(h) => jumpLocalFn?.(h)}
                  onSelectRemote={(h) => jumpRemoteFn?.(h)}
                  outlineOpen={outlineOpen}
                  backlinksOpen={backlinksOpen}
                  localOutline={localOutline}
                  remoteOutline={remoteOutline}
                />
              )}
            </Each>
          </View>
        </NavPage>
      }
    >
      <NoteEditorPage
        draftKey={editKey}
        rootId={props.target.rootId}
        connection={activeConn}
        active={props.active}
        backLabel={compactBackTitle(currentTitle())}
        onCopy={copyNoteText}
        onClose={() => clearNoteDraft(editKey)}
        onSaved={(saved) => {
          clearNoteDraft(editKey);
          bumpNotesVersion();
          currentContent.set(saved.content);
          currentRevision.set(saved.revision);
          currentTitle.set(noteTitle(saved.title));
          reloadTick.update((n) => n + 1);
          if (saved.id !== props.noteId) props.onOpen(saved.id);
        }}
      />
    </If>
  );
}

function NoteReader(props: {
  target: NotesConnection;
  id: string;
  reloadTick: Signal<number>;
  onOpen: (id: string) => void;
  onOpenAllNotes?: () => void;
  onScrollPastTitle: (past: boolean) => void;
  onReset: (preserveJumpBindings?: boolean) => void;
  onLoaded: (info: {
    uri?: string;
    title: string;
    content: string;
    revision: string | null;
    isLong: boolean;
    localOutline: LocalNoteHeading[];
  }) => void;
  onRemoteOutline: (headings: NoteOutlineHeading[]) => void;
  onBindJumpLocal: (fn: (heading: LocalNoteHeading) => void) => void;
  onBindJumpRemote: (fn: (heading: NoteOutlineHeading) => void) => void;
  onSelectLocal: (heading: LocalNoteHeading) => void;
  onSelectRemote: (heading: NoteOutlineHeading) => void;
  outlineOpen: Signal<boolean>;
  backlinksOpen: Signal<boolean>;
  localOutline: Signal<LocalNoteHeading[]>;
  remoteOutline: Signal<NoteOutlineHeading[]>;
}) {
  const insets = safeAreaInsets();
  const picture = signal<Picture | null>(null);
  const selectedSection = signal<NoteOutlineHeading | null>(null);
  let textViewRef: TextViewRef | undefined;
  let scrollRef: ScrollRef | undefined;
  cleanup(props.onReset);

  const note = resource(
    props.reloadTick,
    async (_tick, { signal: abort }): Promise<ReaderState | null> => {
      try {
        const { note: doc } = await queryNotes(props.target, 'read', { id: props.id });
        if (!doc || abort.aborted) {
          if (!abort.aborted) props.onReset(true);
          return null;
        }
        if (doc.id !== props.id) throw new Error('Unexpected note');
        const document = noteDocument(doc.content);
        const title = noteTitle(doc.title);
        const first = document?.blocks[0];
        const hasHeadingTitle =
          first &&
          (first.type === 'heading' || first.type === 'paragraph') &&
          TextView.plainText({ blocks: [first] }) === title;
        const localOutline = document ? extractNoteOutline(document.blocks) : [];
        const revision = doc.revision ?? null;
        const isLong = document === null;
        props.onLoaded({
          uri: doc.uri,
          title,
          content: doc.content,
          revision,
          isLong,
          localOutline,
        });
        return {
          uri: doc.uri,
          title,
          content: doc.content,
          revision,
          updatedAt: doc.updatedAt,
          isLong,
          showInlineTitle: !hasHeadingTitle,
          document,
          localOutline,
        };
      } catch (err) {
        if (!abort.aborted) props.onReset(true);
        throw err;
      }
    },
  );

  // For > 256 KB notes, request outline mode only after full document parsing returns null.
  // When a long note has no # ATX headings, synthesize 400-line sections from totalLines so it stays readable.
  const longOutline = resource(
    () => (note.state() === 'ready' && note() && note()!.document === null ? props.id : null),
    async (id) => {
      const result = await queryNotes(props.target, 'read', { id, mode: 'outline' });
      let headings = result.outline ?? [];
      if (headings.length === 0) {
        const total = Math.max(result.totalLines ?? 0, 400);
        const chunk = 400;
        const synthetic: NoteOutlineHeading[] = [];
        for (let start = 1; start <= total; start += chunk) {
          const end = Math.min(total, start + chunk - 1);
          synthetic.push({ level: 1, text: `${start}–${end}`, startLine: start, endLine: end });
        }
        headings = synthetic;
      } else if (headings[0]!.startLine > 1) {
        const endLine = headings[0]!.startLine - 1;
        headings = [{ level: 1, text: `1–${endLine}`, startLine: 1, endLine }, ...headings];
      }
      props.onRemoteOutline(headings);
      if (headings.length > 0 && !selectedSection()) {
        selectedSection.set(headings[0]);
      }
      return headings;
    },
  );

  const sectionContent = resource(
    () => {
      const sec = selectedSection();
      return sec ? { id: props.id, startLine: sec.startLine, endLine: sec.endLine } : null;
    },
    async (input) => {
      const result = await queryNotes(props.target, 'read', input);
      const raw = result.note?.content ?? '';
      return { raw, document: noteDocument(raw) };
    },
  );

  props.onBindJumpLocal((heading) => {
    textViewRef?.scrollToBlock(heading.blockIndex, {
      viewPosition: 0,
      viewOffset: 12,
      animated: !reduceMotion(),
    });
  });
  props.onBindJumpRemote((heading) => {
    selectedSection.set(heading);
    scrollRef?.scrollTo({ y: 0, animated: !reduceMotion() });
  });

  const metadata = (updatedAt?: number) => {
    const parts: string[] = [];
    if (updatedAt) parts.push(formatCompactTime(updatedAt));
    const dir = noteFolder(props.id);
    if (dir) parts.push(dir);
    const host = hostById(props.target.rootId)?.hostName;
    if (host) parts.push(host);
    return parts.join(' · ');
  };

  const handleLink = (url: string) => {
    const linkedNoteId = normalizeNoteUriTarget(url);
    if (linkedNoteId) {
      props.onOpen(linkedNoteId);
      return;
    }
    openChatLink(url);
  };

  const renderImage = (
    image: { src: string; alt?: string },
    context: { flow: 'inline' | 'block' },
  ) => {
    const id = noteAssetId(image.src);
    if (!id) {
      return (
        <Text style={{ ...type.body, color: token('muted-foreground') }}>
          {tr('Image not loaded')}
        </Text>
      );
    }
    const name = image.alt || tr('Attachment preview');
    if (context.flow === 'inline') {
      return (
        <Button
          accessibilityLabel={tr('Preview {name}', { name })}
          onPress={() => picture.set({ id, name })}
          style={{
            width: 44,
            height: 44,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="photo" size={18} color={token('primary')} />
        </Button>
      );
    }
    return (
      <Button
        accessibilityLabel={tr('Preview {name}', { name })}
        onPress={() => picture.set({ id, name })}
        activeStyle={{ backgroundColor: token('row-pressed') }}
        style={{
          minHeight: 52,
          paddingHorizontal: 14,
          paddingVertical: 10,
          borderRadius: 12,
          borderCurve: 'continuous',
          backgroundColor: token('inline-card'),
          borderColor: token('border'),
          borderWidth: increaseContrast() ? 1 : spacing.hairline,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 12,
        }}
      >
        <View
          style={{
            width: 34,
            height: 34,
            borderRadius: 8,
            borderCurve: 'continuous',
            backgroundColor: token('surface'),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="photo" size={18} color={token('primary')} />
        </View>
        <View style={{ flex: 1, minWidth: 0, gap: 1 }}>
          <Text
            style={{
              ...type.subheadlineMedium,
              color: token('foreground'),
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {name}
          </Text>
          <Text
            style={{
              ...type.footnote,
              color: token('muted-foreground'),
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {tr('View image')}
          </Text>
        </View>
        <Icon name="chevronRight" size={15} color={token('tertiary-foreground')} />
      </Button>
    );
  };

  return (
    <Scroll
      ref={(ref) => (scrollRef = ref)}
      style={{ flex: 1, backgroundColor: token('canvas') }}
      contentStyle={{
        paddingHorizontal: spacing.pageX,
        paddingTop: (useLiquidGlass() ? insets().top : 0) + 8,
        paddingBottom: insets().bottom + spacing.sectionGap + 16,
      }}
      onScroll={({ offset }) => props.onScrollPastTitle(offset.y > 44)}
    >
      <If when={note.loading()}>
        <ListSkeleton />
      </If>
      <If when={note.state() === 'errored'}>
        <EmptyState
          icon="file"
          title={tr('Could not load this note.')}
          actionTitle={tr('Retry')}
          onAction={note.refetch}
        />
      </If>
      <If when={note.state() === 'ready' && !note()}>
        <View style={{ paddingTop: 24 }}>
          <EmptyState
            icon="file"
            tint="muted"
            title={tr('Note not found')}
            subtitle={tr('Note may have been moved or deleted on your computer.')}
            actionTitle={props.onOpenAllNotes ? tr('View all notes') : undefined}
            onAction={props.onOpenAllNotes}
          >
            <View
              style={{
                paddingHorizontal: 10,
                paddingVertical: 4,
                borderRadius: 8,
                borderCurve: 'continuous',
                backgroundColor: token('inline-card'),
              }}
            >
              <Text
                style={{
                  ...type.footnote,
                  color: token('muted-foreground'),
                  fontVariant: ['tabular-nums'],
                }}
              >
                {noteUri(props.id)}
              </Text>
            </View>
          </EmptyState>
        </View>
      </If>
      <If when={note()}>
        {(entry) => (
          <View style={{ gap: 14 }}>
            <If when={metadata(entry().updatedAt)}>
              <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
                {metadata(entry().updatedAt)}
              </Text>
            </If>
            <If when={entry().showInlineTitle}>
              <Text style={{ ...type.title2, color: token('foreground') }}>{entry().title}</Text>
            </If>
            <If
              when={entry().document !== null}
              else={
                <View style={{ gap: 12 }}>
                  <BannerNotice tone="info" title={tr('This note is long; showing by section.')} />
                  <If when={longOutline.loading()}>
                    <ListSkeleton />
                  </If>
                  <If when={longOutline.state() === 'errored'}>
                    <EmptyState
                      icon="file"
                      title={tr('Could not load the outline.')}
                      actionTitle={tr('Retry')}
                      onAction={longOutline.refetch}
                    />
                  </If>
                  <If when={(longOutline() ?? []).length > 0 && !selectedSection()}>
                    <InsetGroup header={tr('Outline')}>
                      <Each of={longOutline() ?? []} key={(h) => String(h.startLine) + h.text}>
                        {(heading, index) => (
                          <GroupRow
                            first={index() === 0}
                            divider={index() < (longOutline() ?? []).length - 1}
                            title={heading().text}
                            chevron
                            onPress={() => selectedSection.set(heading())}
                          />
                        )}
                      </Each>
                    </InsetGroup>
                  </If>
                  <If when={selectedSection()}>
                    {(sec) => (
                      <View style={{ gap: 10 }}>
                        <View
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            justifyContent: 'space-between',
                            gap: 8,
                          }}
                        >
                          <Text
                            style={{
                              ...type.headline,
                              color: token('foreground'),
                              flex: 1,
                              numberOfLines: 2,
                              textOverflow: 'ellipsis',
                            }}
                          >
                            {sec().text}
                          </Text>
                          <If when={(longOutline() ?? []).length >= 2}>
                            <ActionButton
                              variant="quiet"
                              compact
                              title={tr('Outline')}
                              onPress={() => props.outlineOpen.set(true)}
                            />
                          </If>
                        </View>
                        <If when={sectionContent.loading()}>
                          <ListSkeleton />
                        </If>
                        <If when={sectionContent.state() === 'errored'}>
                          <EmptyState
                            icon="file"
                            title={tr('Could not load this section.')}
                            actionTitle={tr('Retry')}
                            onAction={sectionContent.refetch}
                          />
                        </If>
                        <If when={sectionContent()}>
                          {(chunk) => (
                            <If
                              when={chunk().document}
                              else={
                                <View selectable>
                                  <Text
                                    style={{
                                      ...type.body,
                                      lineHeight: 24,
                                      color: token('foreground'),
                                    }}
                                  >
                                    {chunk().raw}
                                  </Text>
                                </View>
                              }
                            >
                              {(doc) => (
                                <Markdown
                                  document={doc()}
                                  selectable
                                  links="report"
                                  onLinkPress={({ url }) => handleLink(url)}
                                  styles={{
                                    root: { color: token('foreground') },
                                    paragraph: { ...type.body, lineHeight: 24 },
                                  }}
                                  renderImage={renderImage}
                                />
                              )}
                            </If>
                          )}
                        </If>
                      </View>
                    )}
                  </If>
                </View>
              }
            >
              <If
                when={entry().document?.blocks.length}
                else={
                  <Text style={{ ...type.body, color: token('muted-foreground') }}>
                    {tr('Empty note')}
                  </Text>
                }
              >
                <Markdown
                  ref={(ref) => (textViewRef = ref)}
                  document={entry().document}
                  virtualized
                  contentStyle={{ gap: 12 }}
                  selectable
                  links="report"
                  onLinkPress={({ url }) => handleLink(url)}
                  styles={{
                    root: { color: token('foreground') },
                    paragraph: { ...type.body, lineHeight: 24 },
                  }}
                  renderImage={renderImage}
                />
              </If>
            </If>
          </View>
        )}
      </If>

      <If when={picture()}>
        {(item) => (
          <NotePicture target={props.target} item={item()} close={() => picture.set(null)} />
        )}
      </If>

      <If when={props.outlineOpen()}>
        <OutlineSheet
          title={note()?.title ?? tr('Outline')}
          local={props.localOutline()}
          remote={props.remoteOutline()}
          onSelectLocal={(h) => {
            props.outlineOpen.set(false);
            props.onSelectLocal(h);
          }}
          onSelectRemote={(h) => {
            props.outlineOpen.set(false);
            props.onSelectRemote(h);
          }}
          close={() => props.outlineOpen.set(false)}
        />
      </If>

      <If when={props.backlinksOpen()}>
        <BacklinksSheet
          target={props.target}
          id={props.id}
          onOpen={(nextId) => {
            props.backlinksOpen.set(false);
            props.onOpen(nextId);
          }}
          close={() => props.backlinksOpen.set(false)}
        />
      </If>
    </Scroll>
  );
}

function OutlineSheet(props: {
  title: string;
  local: LocalNoteHeading[];
  remote: NoteOutlineHeading[];
  onSelectLocal: (heading: LocalNoteHeading) => void;
  onSelectRemote: (heading: NoteOutlineHeading) => void;
  close: () => void;
}) {
  const insets = safeAreaInsets();
  const isRemote = () => props.remote.length > 0;
  return (
    <Dialog
      presentation="pageSheet"
      detents={['medium', 'large']}
      grabber
      animation={reduceMotion() ? 'none' : 'slide'}
      accessibilityLabel={tr('Outline')}
      onOpenChange={({ open }) => {
        if (!open) props.close();
      }}
      style={{ flex: 1, backgroundColor: token('grouped-bg') }}
    >
      <View
        style={{
          flex: 1,
          paddingTop: 'calc(env(safe-area-inset-top) + 12px)',
          paddingBottom: insets().bottom,
        }}
      >
        <SheetHeader title={tr('Outline')} action={tr('Close')} onPress={props.close} />
        <Scroll
          style={{ flex: 1 }}
          contentStyle={{ paddingTop: 8, paddingBottom: spacing.sectionGap }}
        >
          <InsetGroup header={props.title}>
            <If when={!isRemote()}>
              <Each of={props.local} key={(h) => String(h.blockIndex) + h.text}>
                {(heading, index) => (
                  <Button
                    onPress={() => props.onSelectLocal(heading())}
                    activeStyle={{ backgroundColor: token('row-pressed') }}
                    style={{
                      minHeight: 44,
                      paddingLeft: 16 + Math.max(0, heading().level - 1) * 14,
                      paddingRight: 16,
                      paddingVertical: 10,
                      justifyContent: 'center',
                    }}
                  >
                    <Text
                      style={{
                        ...(heading().level <= 1 ? type.headline : type.body),
                        color: token('foreground'),
                        numberOfLines: 2,
                        textOverflow: 'ellipsis',
                      }}
                    >
                      {heading().text}
                    </Text>
                  </Button>
                )}
              </Each>
            </If>
            <If when={isRemote()}>
              <Each of={props.remote} key={(h) => String(h.startLine) + h.text}>
                {(heading) => (
                  <Button
                    onPress={() => props.onSelectRemote(heading())}
                    activeStyle={{ backgroundColor: token('row-pressed') }}
                    style={{
                      minHeight: 44,
                      paddingLeft: 16 + Math.max(0, heading().level - 1) * 14,
                      paddingRight: 16,
                      paddingVertical: 10,
                      justifyContent: 'center',
                    }}
                  >
                    <Text
                      style={{
                        ...(heading().level <= 1 ? type.headline : type.body),
                        color: token('foreground'),
                        numberOfLines: 2,
                        textOverflow: 'ellipsis',
                      }}
                    >
                      {heading().text}
                    </Text>
                  </Button>
                )}
              </Each>
            </If>
          </InsetGroup>
        </Scroll>
      </View>
    </Dialog>
  );
}

function BacklinksSheet(props: {
  target: NotesConnection;
  id: string;
  onOpen: (id: string) => void;
  close: () => void;
}) {
  const insets = safeAreaInsets();
  const data = resource(() => queryNotes(props.target, 'backlinks', { id: props.id }));
  return (
    <Dialog
      presentation="pageSheet"
      detents={['medium', 'large']}
      grabber
      animation={reduceMotion() ? 'none' : 'slide'}
      accessibilityLabel={tr('Backlinks')}
      onOpenChange={({ open }) => {
        if (!open) props.close();
      }}
      style={{ flex: 1, backgroundColor: token('grouped-bg') }}
    >
      <View
        style={{
          flex: 1,
          paddingTop: 'calc(env(safe-area-inset-top) + 12px)',
          paddingBottom: insets().bottom,
        }}
      >
        <SheetHeader title={tr('Backlinks')} action={tr('Close')} onPress={props.close} />
        <Scroll
          style={{ flex: 1 }}
          contentStyle={{ paddingTop: 8, paddingBottom: spacing.sectionGap }}
        >
          <If when={data.loading()}>
            <ListSkeleton />
          </If>
          <If when={data.state() === 'errored'}>
            <EmptyState
              icon="link"
              title={tr('Could not load backlinks.')}
              actionTitle={tr('Retry')}
              onAction={data.refetch}
            />
          </If>
          <If when={data.state() === 'ready' && (data()?.backlinks.length ?? 0) === 0}>
            <EmptyState icon="link" title={tr('No backlinks')} />
          </If>
          <If when={(data()?.backlinks.length ?? 0) > 0}>
            <InsetGroup>
              <Each of={data()?.backlinks ?? []} key={(b) => b.note.id}>
                {(item, index) => (
                  <GroupRow
                    first={index() === 0}
                    divider={index() < (data()?.backlinks.length ?? 0) - 1}
                    title={noteTitle(item().note.title)}
                    subtitle={noteFolder(item().note.id) ?? undefined}
                    chevron
                    onPress={() => props.onOpen(item().note.id)}
                  />
                )}
              </Each>
            </InsetGroup>
          </If>
        </Scroll>
      </View>
    </Dialog>
  );
}

function NotePicture(props: { target: NotesConnection; item: Picture; close: () => void }) {
  const image = resource(({ signal: abort }) => noteImage(props.target, props.item.id, abort));
  const url = signal<string | null>(null);
  effect(() => {
    const result = image();
    if (image.state() !== 'ready' || !result || result.kind !== 'image') return;
    const src = URL.createObjectURL(result.blob);
    url.set(src);
    cleanup(() => URL.revokeObjectURL(src));
  });
  const size = signal({ width: 0, height: 0 });
  return (
    <Dialog
      presentation="fullScreen"
      animation={reduceMotion() ? 'none' : 'fade'}
      accessibilityLabel={props.item.name}
      onOpenChange={({ open }) => {
        if (!open) props.close();
      }}
      style={{ flex: 1, backgroundColor: token('background') }}
    >
      <View
        style={{
          flex: 1,
          paddingTop: 'env(safe-area-inset-top)',
          paddingBottom: 'env(safe-area-inset-bottom)',
          paddingLeft: 'env(safe-area-inset-left)',
          paddingRight: 'env(safe-area-inset-right)',
        }}
      >
        <View style={{ alignItems: 'flex-end', paddingHorizontal: spacing.pageX }}>
          <ActionButton title={tr('Close')} variant="quiet" onPress={props.close} />
        </View>
        <View style={{ flex: 1 }} onLayout={({ bounds }) => size.set(bounds.size)}>
          <If when={image.loading()}>
            <ListSkeleton />
          </If>
          <If when={!image.loading() && !url()}>
            <EmptyState
              icon="file"
              title={
                image()?.kind === 'tooLarge'
                  ? platform.os === 'android'
                    ? tr('This image is too large to display on this device.')
                    : tr('This image is too large to display on iPhone.')
                  : tr('Could not load attachment')
              }
              actionTitle={image()?.kind === 'tooLarge' ? undefined : tr('Retry')}
              onAction={image()?.kind === 'tooLarge' ? undefined : image.refetch}
            />
          </If>
          <If when={size().width && size().height ? url() : null}>
            {(src) => (
              <Scroll
                minimumZoomScale={1}
                maximumZoomScale={4}
                centerContent
                bounces={false}
                scrollbar={false}
                style={{ flex: 1 }}
              >
                <Image
                  testID="note-image-preview"
                  src={src()}
                  accessibilityLabel={props.item.name}
                  style={{ width: size().width, height: size().height, objectFit: 'contain' }}
                  onError={() => url.set(null)}
                />
              </Scroll>
            )}
          </If>
        </View>
      </View>
    </Dialog>
  );
}

const editorShortcuts: Array<{ kind: MarkdownShortcutKind; label: string; a11y: () => string }> = [
  { kind: 'heading', label: 'H', a11y: () => tr('Heading') },
  { kind: 'task', label: '- [ ]', a11y: () => tr('Task list') },
  { kind: 'bullet', label: '•', a11y: () => tr('Bullet list') },
  { kind: 'bold', label: 'B', a11y: () => tr('Bold') },
  { kind: 'code', label: '`', a11y: () => tr('Code') },
  { kind: 'quote', label: '>', a11y: () => tr('Quote') },
];

function NoteEditorPage(props: {
  draftKey: string;
  rootId: string;
  connection: () => NotesConnection | null;
  active: () => boolean;
  backLabel: string;
  onCopy: (text: string) => Promise<void>;
  onClose: () => void;
  onSaved: (note: { id: string; title: string; content: string; revision: string }) => void;
}) {
  const insets = safeAreaInsets();
  const saving = signal(false);
  const composing = signal(false);
  const dialogOpen = signal(false);
  const errorText = signal<string | null>(null);
  const selection = signal({ start: 0, end: 0 });
  let inputRef: InputRef | undefined;

  const draft = () => getNoteDraft(props.draftKey);
  const dirty = () => isNoteDraftDirty(draft());
  const online = () => props.connection() !== null;
  const doneDisabled = () => saving() || (!online() && (dirty() || composing()));
  const hostName = () => hostById(props.rootId)?.hostName ?? '';

  const updateBody = (body: string) => {
    const current = draft();
    if (!current) return;
    errorText.set(null);
    setNoteDraft(props.draftKey, { ...current, body });
  };

  const applyShortcut = (kind: MarkdownShortcutKind) => {
    if (composing()) return;
    const current = draft();
    if (!current) return;
    const next = applyMarkdownShortcut(current.body, selection(), kind);
    setNoteDraft(props.draftKey, { ...current, body: next.body });
    selection.set({ start: next.start, end: next.end });
    setTimeout(() => inputRef?.setSelection(next.start, next.end), 0);
  };

  const settleSaved = (
    submitted: NoteDraft,
    saved: { id: string; title: string; content: string; revision: string },
  ) => {
    const latest = getNoteDraft(props.draftKey);
    // Preserve edits typed while the save request was in flight instead of wiping them.
    if (latest && latest.body !== submitted.body) {
      const split = splitNoteFrontmatter(saved.content);
      setNoteDraft(props.draftKey, {
        ...latest,
        mode: 'edit',
        noteId: saved.id,
        frontmatter: split.frontmatter,
        initialBody: split.body,
        expectedRevision: saved.revision,
      });
      bumpNotesVersion();
      return false;
    }
    props.onSaved(saved);
    return true;
  };

  const copyDraft = async (fallback: NoteDraft) => {
    const current = draft() ?? fallback;
    await props.onCopy(joinNoteFrontmatter(current.frontmatter, current.body));
  };

  const save = async (overrideRevision?: string | null): Promise<boolean> => {
    const submitted = draft();
    if (!submitted || saving()) return false;
    if (!isNoteDraftDirty(submitted)) {
      props.onClose();
      return true;
    }
    const conn = props.connection();
    if (!conn) return false;
    inputRef?.commitComposition();
    saving.set(true);
    errorText.set(null);
    try {
      const fullContent = joinNoteFrontmatter(submitted.frontmatter, submitted.body);
      if (submitted.mode === 'create') {
        const res = await mutateNotes(conn, 'create', { content: fullContent });
        return settleSaved(submitted, res.note);
      }
      const res = await mutateNotes(conn, 'edit', {
        id: submitted.noteId!,
        content: fullContent,
        expectedRevision:
          overrideRevision !== undefined ? overrideRevision : submitted.expectedRevision,
      });
      if (res.kind === 'updated') {
        return settleSaved(submitted, res.note);
      }
      if (res.kind === 'conflict') {
        dialogOpen.set(true);
        const { action } = await AlertDialog.show({
          title: tr('Note was updated on {hostName}.', { hostName: hostName() }),
          actions: [
            { id: 'copy', label: tr('Copy draft') },
            { id: 'load_latest', label: tr('Load latest'), role: 'destructive' },
            { id: 'overwrite', label: tr('Overwrite with mine'), role: 'destructive' },
            { id: 'cancel', label: tr('Keep editing'), role: 'cancel' },
          ],
        }).finally(() => dialogOpen.set(false));
        if (action === 'copy') {
          await copyDraft(submitted);
        } else if (action === 'load_latest') {
          const latest = splitNoteFrontmatter(res.current.content);
          setNoteDraft(props.draftKey, {
            ...submitted,
            frontmatter: latest.frontmatter,
            initialBody: latest.body,
            body: latest.body,
            expectedRevision: res.current.revision,
          });
        } else if (action === 'overwrite') {
          saving.set(false);
          return await save(res.current.revision);
        }
        return false;
      }
      if (res.kind === 'not_found') {
        dialogOpen.set(true);
        const { action } = await AlertDialog.show({
          title: tr('Note was deleted on {hostName}.', { hostName: hostName() }),
          actions: [
            { id: 'create_copy', label: tr('Save as new note') },
            { id: 'copy', label: tr('Copy draft') },
            { id: 'cancel', label: tr('Keep editing'), role: 'cancel' },
          ],
        }).finally(() => dialogOpen.set(false));
        if (action === 'create_copy') {
          const created = await mutateNotes(conn, 'create', { content: fullContent });
          return settleSaved(submitted, created.note);
        }
        if (action === 'copy') await copyDraft(submitted);
        return false;
      }
      return false;
    } catch {
      errorText.set(tr('Could not save note.'));
      return false;
    } finally {
      saving.set(false);
    }
  };

  const leave = async () => {
    if (dialogOpen() || saving()) return;
    if (!dirty()) {
      props.onClose();
      return;
    }
    dialogOpen.set(true);
    const { action } = await AlertDialog.show({
      title: online() ? tr('Save changes?') : tr('{name} is offline', { name: hostName() }),
      description: tr('Your changes have not been saved to {hostName}.', { hostName: hostName() }),
      actions: [
        online() ? { id: 'save', label: tr('Save') } : { id: 'copy', label: tr('Copy draft') },
        { id: 'discard', label: tr('Discard changes'), role: 'destructive' },
        { id: 'cancel', label: tr('Keep editing'), role: 'cancel' },
      ],
    }).finally(() => dialogOpen.set(false));
    if (action === 'discard') props.onClose();
    else if (action === 'save') await save();
    else if (action === 'copy') {
      const current = draft();
      if (current) await copyDraft(current);
    }
  };

  effect(() => {
    if (!props.active()) return;
    cleanup(keymap.bind('mod+s', () => void save(), { when: 'always', title: tr('Save') }));
    cleanup(keymap.bind('escape', () => void leave(), { when: 'always' }));
  });

  const kbHeight = () => keyboardFrame().height;

  return (
    <NavPage
      title={saving() ? tr('Saving…') : ''}
      headerLargeTitle={false}
      headerTransparent={false}
      headerShadowVisible={false}
      hidesBottomBarWhenPushed
      popOnBack={false}
      onBackPress={() => void leave()}
      ios={{
        headerRightItems: [
          {
            key: 'note-done',
            systemItem: 'done',
            label: tr('Done'),
            disabled: doneDisabled(),
            onPress: () => void save(),
          },
        ],
      }}
      headerRight={
        platform.os === 'android' ? (
          <ActionButton
            variant="quiet"
            compact
            minHeight={44}
            title={tr('Done')}
            disabled={doneDisabled()}
            onPress={() => void save()}
          />
        ) : undefined
      }
      header={
        <ScreenHeader
          title={saving() ? tr('Saving…') : ''}
          backLabel={props.backLabel}
          onBack={() => void leave()}
          trailing={
            <ActionButton
              variant="quiet"
              compact
              minHeight={44}
              title={tr('Done')}
              disabled={doneDisabled()}
              onPress={() => void save()}
            />
          }
        />
      }
      style={{ flex: 1 }}
    >
      <View style={{ flex: 1, backgroundColor: token('canvas') }}>
        <View>
          <If when={!online()}>
            <View style={{ paddingHorizontal: spacing.pageX, paddingTop: 8 }}>
              <BannerNotice
                tone="warning"
                title={tr('{hostName} is offline · Draft kept on this device', {
                  hostName: hostName(),
                })}
              />
            </View>
          </If>
          <If when={online() ? errorText() : null}>
            {(msg) => (
              <View style={{ paddingHorizontal: spacing.pageX, paddingTop: 8 }}>
                <BannerNotice tone="destructive" title={msg()} />
              </View>
            )}
          </If>
        </View>
        <Scroll
          style={{ flex: 1 }}
          keyboardDismissMode="interactive"
          keyboardShouldPersistTaps="handled"
          contentStyle={{
            flexGrow: 1,
            paddingHorizontal: spacing.pageX,
            paddingTop: 12,
            paddingBottom: kbHeight() > 0 ? kbHeight() + 44 + 16 : insets().bottom + 24,
          }}
        >
          <Input
            ref={(ref) => (inputRef = ref)}
            multiline
            autoFocus={draft()?.mode === 'create'}
            accessibilityLabel={tr('Start writing…')}
            placeholder={tr('Start writing…')}
            value={draft()?.body ?? ''}
            onChange={({ value }) => updateBody(value)}
            onSelectionChange={({ start, end }) => selection.set({ start, end })}
            onCompositionChange={({ composing: active }) => composing.set(active)}
            style={{
              flex: 1,
              minHeight: 320,
              ...type.body,
              lineHeight: 24,
              color: token('foreground'),
              backgroundColor: token('canvas'),
            }}
          />
        </Scroll>
        <If when={kbHeight() > 0}>
          <View
            style={{
              position: 'absolute',
              left: 0,
              right: 0,
              bottom: kbHeight(),
              height: 44,
              paddingLeft: insets().left,
              paddingRight: insets().right,
              flexDirection: 'row',
              alignItems: 'center',
              backgroundColor: token('surface'),
              borderTopWidth: spacing.hairline,
              borderTopColor: token('separator'),
            }}
          >
            <Scroll
              horizontal
              scrollbar={false}
              keyboardShouldPersistTaps="always"
              style={{ flex: 1 }}
              contentStyle={{
                flexDirection: 'row',
                alignItems: 'center',
                paddingHorizontal: 8,
                gap: 2,
              }}
            >
              <Each of={editorShortcuts} key={(item) => item.kind}>
                {(item) => (
                  <Button
                    accessibilityLabel={item().a11y()}
                    onPress={() => applyShortcut(item().kind)}
                    activeStyle={{ backgroundColor: token('row-pressed') }}
                    style={{
                      minWidth: 44,
                      height: 44,
                      paddingHorizontal: 10,
                      borderRadius: 8,
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Text
                      style={{
                        ...type.subheadlineMedium,
                        fontWeight: item().kind === 'bold' ? '700' : '600',
                        color: token('foreground'),
                      }}
                    >
                      {item().label}
                    </Text>
                  </Button>
                )}
              </Each>
            </Scroll>
            <View
              style={{
                width: spacing.hairline,
                height: 24,
                backgroundColor: token('separator'),
              }}
            />
            <Button
              accessibilityLabel={tr('Hide keyboard')}
              onPress={() => inputRef?.blur()}
              style={{
                width: 44,
                height: 44,
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon name="keyboardDown" size={20} color={token('muted-foreground')} />
            </Button>
          </View>
        </If>
      </View>
    </NavPage>
  );
}
