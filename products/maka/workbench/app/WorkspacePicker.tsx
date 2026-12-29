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
  Button,
  textTooltip,
  fontSizes,
  fontWeights,
  captionTextStyle,
  controlWellRadius,
  ink,
  menuDetailTextStyle,
  PILL,
  radius,
  segmentedThumbStyle,
} from './ui';
import { createText, errorText, message, UiError } from './text';
import { tr } from './locale';
import {
  batch,
  cleanup,
  computed,
  effect,
  inputAction,
  platform,
  signal,
  Text,
  untracked,
  View,
  List,
} from 'nsh';
import type { ListRef, Signal } from 'nsh';
import { keymap } from 'nsh';
import { windowSize } from 'nsh';
import { host as shell } from 'nsh';
import { useHost } from './host';
import type { RootClient } from './rootClient';
import type {
  AgentDirectory,
  AgentDirectoryPage,
  AgentWorkspaceSelection,
} from '../../../../packages/plugin-sdk/src/index.js';
import { C, controlDisabledStyle, shortcut, stateLayer } from './ui';
import { InlineCallout, RegionEmptyError } from './Feedback';
import { Icon } from './Icon';
import { ownTitleBar } from './chrome';
import { DialogClose, DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { SettingsButton, SettingsSearch } from './SettingsPage';
import {
  extendWorkspaceTrail,
  joinWorkspacePath,
  normalizePastedWorkspacePath,
  parseRecentWorkspaces,
  workspacePathTrail,
  type RecentWorkspace,
} from './workspacePickerCore';

type Location = {
  id: number;
  trail: AgentDirectory[];
  page: Signal<AgentDirectoryPage | null>;
  entries: Signal<AgentDirectory[]>;
  reading: boolean;
};
type PickerRow = AgentDirectory & { kind: 'folder' | 'recent' | 'result' | 'path' };
type RecursiveSearch = {
  location: number;
  query: string;
  entries: PickerRow[];
  reading: boolean;
  failed: boolean;
};
type BrowseAction = { location: number; path: string };
type FolderAction = { location: number; path: string };
type CandidateEntry = {
  path: unknown;
  kind: 'file' | 'directory' | 'symlink' | 'other';
};
type CandidateSubscription = {
  next(): Promise<{ entries: readonly CandidateEntry[] } | null>;
  close(): Promise<void>;
};
export type WorkspaceCandidateSearch = (input: {
  target: { kind: 'draft'; workspace: { kind: 'directory'; path: string } };
  directory: null;
  query: string;
  directoriesOnly?: boolean;
}) => Promise<CandidateSubscription>;

export type WorkspacePickerTarget = {
  rootId: string;
  name: string;
  kind: 'local' | 'wsl' | 'remote';
  hostFs: boolean;
  wslDistro?: string | null;
  query: RootClient['query'];
  subscribe?: WorkspaceCandidateSearch;
};

export function WorkspacePicker(props: {
  instance: number;
  current(): boolean;
  close(instance: number): boolean;
  create(workspace: AgentWorkspaceSelection, label?: string, rootId?: string): Promise<void> | void;
  purpose?: 'workspace' | 'project';
  target?: {
    name: string;
    hostFs: boolean;
    wslDistro?: string | null;
    query: RootClient['query'];
    subscribe?: WorkspaceCandidateSearch;
  };
  targets?: readonly WorkspacePickerTarget[];
  initialRootId?: string;
  validateTarget?(rootId: string): string | null;
}) {
  const host = useHost();
  const selectedTargetId = signal<string | null>(
    props.initialRootId ?? props.targets?.[0]?.rootId ?? null,
  );
  const activeTarget = () =>
    props.targets?.find((item) => item.rootId === selectedTargetId()) ??
    props.targets?.[0] ??
    props.target;
  const queryHost: RootClient['query'] = (...args) =>
    (activeTarget()?.query ?? host.query)(...args);
  const targetSubscribe = (): WorkspaceCandidateSearch | undefined => {
    const target = activeTarget()?.subscribe;
    if (target) return target;
    if (typeof host.subscribe !== 'function') return undefined;
    return (input) => host.subscribe('agent', 'fileCandidates', input);
  };
  const localFilesystem = () => activeTarget()?.hostFs ?? host.localFolderPicker !== false;
  const picking = signal(false);
  const query = signal('');
  const selected = signal(0);
  const loading = signal(false);
  const error = createText();
  const viewportHeight = signal(0);
  let alive = true;
  let serial = 0;
  const newLocation = (trail: AgentDirectory[]): Location => ({
    id: ++serial,
    trail,
    page: signal<AgentDirectoryPage | null>(null),
    entries: signal<AgentDirectory[]>([]),
    reading: false,
  });
  const location = signal(newLocation([]));
  const entries = () => location().entries();
  let list: ListRef | undefined;
  const cardFocused = signal(false);
  const searchFocused = signal(false);
  const owns = (read: Location) => alive && props.current() && location() === read;
  const currentDirectory = (read = location()) => {
    const page = read.page();
    return page?.kind === 'children' ? page.directory : null;
  };
  const currentDirectoryPath = computed(() => currentDirectory()?.path ?? null);
  const recentsEnabled = () => !props.targets;
  const recent = signal<RecentWorkspace[]>([]);
  const recentRows = computed<PickerRow[]>(() =>
    recentsEnabled()
      ? recent().map((item) => ({ kind: 'recent', name: item.path, path: item.path }))
      : [],
  );
  const recursive = signal<RecursiveSearch | null>(null);
  const searchRetry = signal(0);
  const directoriesOnlyByTarget = new Map<string, boolean>();
  let searchGeneration = 0;
  const asRows = (
    items: readonly AgentDirectory[],
    kind: PickerRow['kind'] = 'folder',
  ): PickerRow[] => items.map((entry) => ({ ...entry, kind }));
  const rootRows = () => {
    const folders = asRows(entries());
    const known = new Set(folders.map((row) => row.path));
    return [...recentRows().filter((row) => !known.has(row.path)), ...folders];
  };
  const filterRows = (rows: readonly PickerRow[], needle: string) =>
    rows.filter(
      (row) =>
        row.name.toLowerCase().includes(needle) ||
        (row.kind === 'recent' && row.path.toLowerCase().includes(needle)),
    );
  const pastedPath = computed(() => normalizePastedWorkspacePath(query()));
  const matches = computed<PickerRow[]>(() => {
    const read = location();
    const value = query().trim();
    const pasted = pastedPath();
    if (pasted) return [{ kind: 'path', name: pasted, path: pasted }];
    if (!value) return read.trail.length ? asRows(entries()) : rootRows();
    const needle = value.toLowerCase();
    if (currentDirectory(read) && typeof targetSubscribe() === 'function') {
      const search = recursive();
      if (search && search.location === read.id && search.query === value) {
        return search.failed ? [] : search.entries;
      }
      return [];
    }
    return filterRows(read.trail.length ? asRows(entries()) : rootRows(), needle);
  });
  const searching = computed(() => {
    const read = location();
    const value = query().trim();
    const search = recursive();
    return (
      Boolean(value) &&
      !pastedPath() &&
      Boolean(currentDirectory(read)) &&
      typeof targetSubscribe() === 'function' &&
      Boolean(search && search.location === read.id && search.query === value && search.reading)
    );
  });
  const recursiveFailure = computed(() => {
    const read = location();
    const value = query().trim();
    const search = recursive();
    return Boolean(
      value &&
        !pastedPath() &&
        currentDirectory(read) &&
        typeof targetSubscribe() === 'function' &&
        search?.location === read.id &&
        search.query === value &&
        search.failed,
    );
  });
  const count = () => Math.max(1, Math.ceil(viewportHeight() / 32));
  const index = () => Math.min(selected(), Math.max(0, matches().length - 1));
  const isSelected = (directory: PickerRow) => {
    const row = matches()[index()];
    return !!row && row.path === directory.path;
  };
  void (async () => {
    if (!recentsEnabled() || typeof host.recentWorkspaces !== 'function') return;
    try {
      const list = parseRecentWorkspaces(await host.recentWorkspaces());
      if (alive) recent.set(list);
    } catch (reason) {
      console.warn('Could not read recent workspaces:', reason);
    }
  })();
  const load = async (read = location()) => {
    const previous = read.page();
    if (
      !owns(read) ||
      read.reading ||
      (previous && (previous.kind !== 'children' || !previous.after))
    )
      return;
    read.reading = true;
    loading.set(true);
    error.set('');
    try {
      if (!read.trail.length && !props.target) await host.refresh();
      const directory = read.trail.at(-1);
      const after = previous?.kind === 'children' ? previous.after : null;
      const page: AgentDirectoryPage = await queryHost(
        'agent',
        'directories',
        directory ? { kind: 'children', path: directory.path, after } : { kind: 'roots' },
      );
      if (!owns(read)) return;
      if ((directory && page.kind !== 'children') || (!directory && page.kind !== 'roots'))
        throw new UiError('The Host returned a different directory view. Reopen the folder.');
      if (page.kind === 'children' && page.after !== null && page.after === after)
        throw new UiError('Folder paging did not advance. Reopen the folder.');
      const rows = new Map(read.entries().map((entry) => [entry.name, entry]));
      for (const entry of page.kind === 'children' ? page.children : page.roots)
        rows.set(entry.name, entry);
      batch(() => {
        read.page.set(page);
        read.entries.set([...rows.values()]);
      });
    } catch (reason) {
      if (owns(read))
        error.set(
          reason instanceof Error && reason.message.includes('agent_directory_unavailable')
            ? message(
                'This folder is unavailable or cannot be opened. Choose another location or retry.',
              )
            : errorText(
                reason,
                'This folder is unavailable or cannot be opened. Choose another location or retry.',
              ),
        );
    } finally {
      read.reading = false;
      if (owns(read)) loading.set(false);
    }
  };
  const navigate = (trail: AgentDirectory[]) => {
    if (!alive || !props.current()) return;
    const read = newLocation(trail);
    batch(() => {
      location.set(read);
      query.set('');
      selected.set(0);
      error.set('');
      loading.set(true);
    });
    list = undefined;
    void load(read);
  };
  effect(() => {
    void searchRetry();
    const read = location();
    const directoryPath = currentDirectoryPath();
    const value = query().trim();
    const pasted = normalizePastedWorkspacePath(value);
    const subscribe = targetSubscribe();
    const generation = ++searchGeneration;
    recursive.set(null);
    if (!value || pasted || !directoryPath || typeof subscribe !== 'function') return;
    let live = true;
    let stream: CandidateSubscription | null = null;
    const targetKey = props.targets
      ? ((activeTarget() as WorkspacePickerTarget | undefined)?.rootId ?? '')
      : '';
    let directoriesOnly = directoriesOnlyByTarget.get(targetKey) !== false;
    const update = (state: RecursiveSearch) => {
      if (live && generation === searchGeneration) recursive.set(state);
    };
    update({ location: read.id, query: value, entries: [], reading: true, failed: false });
    cleanup(() => {
      live = false;
      void stream?.close().catch(() => undefined);
    });
    void (async () => {
      try {
        const request = {
          target: {
            kind: 'draft' as const,
            workspace: { kind: 'directory' as const, path: directoryPath },
          },
          directory: null,
          query: value,
        };
        let sub: CandidateSubscription | undefined;
        if (directoriesOnly) {
          try {
            sub = await subscribe({ ...request, directoriesOnly: true });
          } catch (reason) {
            if (!live || generation !== searchGeneration) throw reason;
          }
        }
        if (!sub) {
          sub = await subscribe(request);
          if (live && generation === searchGeneration)
            directoriesOnlyByTarget.set(targetKey, false);
        }
        if (!live || generation !== searchGeneration) {
          await sub.close();
          return;
        }
        stream = sub;
        const rows = new Map<string, PickerRow>();
        for (;;) {
          const page = await sub.next();
          if (!live || generation !== searchGeneration || !page) break;
          for (const entry of page.entries) {
            if (entry.kind !== 'directory') continue;
            const relative = host.pathLabel(entry.path);
            if (!relative || relative.includes('\uFFFD')) continue;
            const full = joinWorkspacePath(directoryPath, relative);
            rows.set(full, { kind: 'result', name: relative, path: full });
          }
          update({
            location: read.id,
            query: value,
            entries: [...rows.values()],
            reading: true,
            failed: false,
          });
        }
        update({
          location: read.id,
          query: value,
          entries: [...rows.values()],
          reading: false,
          failed: false,
        });
      } catch (reason) {
        console.warn('Could not search folders recursively:', reason);
        update({
          location: read.id,
          query: value,
          entries: [],
          reading: false,
          failed: true,
        });
      } finally {
        if (stream) {
          const finished = stream;
          stream = null;
          void finished.close().catch(() => undefined);
        }
      }
    })();
  });
  const browse = (action: BrowseAction) => {
    const read = location();
    if (!owns(read) || action.location !== read.id) return;
    const directory = matches().find((entry) => entry.path === action.path);
    if (!directory) return;
    if (directory.kind === 'path') {
      navigate(workspacePathTrail(directory.path));
      return;
    }
    if (error()) return;
    if (!read.trail.length && directory.kind === 'folder') {
      navigate([...read.trail, { name: directory.name, path: directory.path }]);
      return;
    }
    navigate(
      extendWorkspaceTrail(read.trail, currentDirectory(read)?.path ?? null, directory.path),
    );
  };
  const back = ({ location: original, roots = false }: { location: number; roots?: boolean }) => {
    const read = location();
    if (owns(read) && original === read.id && read.trail.length)
      navigate(roots ? [] : read.trail.slice(0, -1));
  };
  const retry = ({ location: original }: { location: number }) => {
    const read = location();
    if (owns(read) && original === read.id) navigate(read.trail);
  };
  const open = signal(true);
  const remember = (path: string) => {
    if (!recentsEnabled() || !path || typeof host.setRecentWorkspace !== 'function') return;
    void host.setRecentWorkspace(path).then(
      (value) => {
        if (alive) recent.set(parseRecentWorkspaces(value));
      },
      (reason) => console.warn('Could not remember recent workspace:', reason),
    );
  };
  const choose = (action: FolderAction) => {
    if (!untracked(open)) return;
    const read = location();
    const directory = currentDirectory();
    if (
      !owns(read) ||
      action.location !== read.id ||
      error() ||
      !directory ||
      directory.path !== action.path
    )
      return;
    const targetRootId = props.targets
      ? (activeTarget() as WorkspacePickerTarget | undefined)?.rootId
      : undefined;
    if (targetRootId && props.validateTarget) {
      const invalid = props.validateTarget(targetRootId);
      if (invalid) {
        error.set(invalid);
        return;
      }
    }
    if (props.close(props.instance)) {
      remember(directory.path);
      void props.create({ kind: 'directory', path: directory.path }, directory.path, targetRootId);
    }
  };
  /** Chooses the workspace with the system's folder dialog (the desktop window's). */
  const chooseFolder = () => {
    if (!alive || !untracked(open) || !props.current() || picking()) return;
    picking.set(true);
    error.set('');
    void (async () => {
      try {
        // The dialog stays open as long as the user needs it.
        const currentTarget = activeTarget();
        const wslDistro = currentTarget ? currentTarget.wslDistro : host.wslDistro;
        const folderParams = wslDistro ? { wslDistro } : {};
        const path: string | null = await shell.call('workspace.chooseFolder', folderParams, {
          timeout: 0,
        });
        if (!path || !alive || !props.current()) return;
        const targetRootId = props.targets
          ? (currentTarget as WorkspacePickerTarget | undefined)?.rootId
          : undefined;
        if (targetRootId && props.validateTarget) {
          const invalid = props.validateTarget(targetRootId);
          if (invalid) {
            error.set(invalid);
            return;
          }
        }
        if (props.close(props.instance)) {
          remember(path);
          void props.create({ kind: 'directory', path }, path, targetRootId);
        }
      } catch (reason) {
        if (alive)
          error.set(
            errorText(
              reason,
              'This folder is unavailable or cannot be opened. Choose another location or retry.',
            ),
          );
      } finally {
        if (alive) picking.set(false);
      }
    })();
  };
  const chooseCurrent = (read: Location) => {
    const directory = currentDirectory(read);
    if (directory) choose({ location: read.id, path: directory.path });
  };
  const move = (read: Location, delta: number) => {
    if (!owns(read)) return;
    const next = Math.max(0, Math.min(matches().length - 1, index() + delta));
    selected.set(next);
    list?.scrollToIndex({ index: next, animated: false, viewPosition: delta > 0 ? 1 : 0 });
    if (!query().trim() && next >= matches().length - 2) void load();
  };
  const activate = (read: Location) => {
    if (!untracked(open) || !owns(read)) return;
    const directory = matches()[index()];
    if (directory) browse({ location: read.id, path: directory.path });
  };
  effect(() => {
    if (!loading() && !error() && !query().trim() && matches().length < count()) void load();
  });
  const dismiss = () => {
    if (platform.idiom === 'terminal') {
      props.close(props.instance);
      return;
    }
    if (untracked(open)) open.set(false);
  };
  cleanup(() => {
    alive = false;
  });
  void load();
  return (
    <ModalDialog
      open={open()}
      size="editor"
      height={Math.min(520, windowSize().height - 32)}
      dismissOnBackdrop
      onCancel={dismiss}
      onClose={() => {
        props.close(props.instance);
      }}
      style={{ gap: 12 }}
    >
      <Each of={[location().id]} key={(id: number) => id}>
        {() => {
          const read = location();
          const status = () => (
            <If
              when={Boolean(error() || recursiveFailure()) && !matches().length}
              else={
                <View style={{ gap: 8, paddingVertical: 12, paddingHorizontal: 4 }}>
                  <If when={loading() || searching()}>
                    <Text style={{ color: C.muted, ...captionTextStyle }}>
                      {searching() ? tr('Searching…') : tr('Loading folders…')}
                    </Text>
                  </If>
                  <If
                    when={
                      !loading() &&
                      !searching() &&
                      !error() &&
                      !recursiveFailure() &&
                      !matches().length
                    }
                  >
                    <Text style={{ color: C.muted, ...captionTextStyle }}>
                      {query()
                        ? tr('No matching folders.')
                        : read.trail.length
                          ? tr('This folder has no subfolders.')
                          : tr('No workspace locations are available.')}
                    </Text>
                  </If>
                </View>
              }
            >
              <RegionEmptyError
                tone="danger"
                icon="folder"
                title={error() || tr('File search failed.')}
                retry={
                  error()
                    ? inputAction(retry, { location: read.id })
                    : () => searchRetry.set(searchRetry() + 1)
                }
                retryLabel={error() ? tr('Retry folder') : tr('Retry')}
              />
            </If>
          );
          effect(() => {
            if (!cardFocused()) return;
            cleanup(keymap.bind('alt+up', () => back({ location: read.id }), { when: 'always' }));
            cleanup(keymap.bind('mod+enter', () => chooseCurrent(read), { when: 'always' }));
          });
          effect(() => {
            if (!searchFocused()) return;
            cleanup(keymap.bind('up', () => move(read, -1), { when: 'always', repeat: true }));
            cleanup(keymap.bind('down', () => move(read, 1), { when: 'always', repeat: true }));
            cleanup(keymap.bind('enter', () => activate(read), { when: 'always' }));
            cleanup(keymap.bind('escape', dismiss, { when: 'always' }));
          });
          return (
            <View
              onFocusIn={() => cardFocused.set(true)}
              onFocusOut={() => cardFocused.set(false)}
              style={{ flex: 1, minHeight: 0, gap: 12 }}
            >
              <DialogHeader
                icon={<Icon name="folder" color={C.secondary} />}
                title={
                  props.purpose === 'project'
                    ? tr('Add project')
                    : activeTarget() && !props.targets
                      ? tr('Choose workspace on {computer}', { computer: activeTarget()!.name })
                      : tr('Choose workspace')
                }
                trailing={<DialogClose onPress={dismiss} />}
              />
              <If when={(props.targets?.length ?? 0) > 1}>
                <View
                  accessibilityLabel={tr('Computers')}
                  style={{
                    flexDirection: 'row',
                    flexWrap: 'wrap',
                    gap: platform.idiom === 'terminal' ? 4 : 2,
                    ...(platform.idiom === 'terminal'
                      ? {}
                      : {
                          padding: 2,
                          borderRadius: controlWellRadius(radius(PILL), 2),
                          backgroundColor: ink(0.055),
                          alignSelf: 'flex-start',
                        }),
                  }}
                >
                  <Each of={props.targets ?? []} key={(item) => item.rootId}>
                    {(item) => (
                      <SettingsButton
                        label={item().kind === 'local' ? tr('This computer') : item().name}
                        selected={selectedTargetId() === item().rootId}
                        tone={selectedTargetId() === item().rootId ? undefined : 'quiet'}
                        style={
                          selectedTargetId() === item().rootId ? segmentedThumbStyle() : undefined
                        }
                        onPress={() => {
                          if (selectedTargetId() === item().rootId) return;
                          selectedTargetId.set(item().rootId);
                          navigate([]);
                        }}
                      />
                    )}
                  </Each>
                </View>
              </If>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                <SettingsButton
                  icon="back"
                  label={tr('Parent')}
                  tone="quiet"
                  disabled={!read.trail.length}
                  accessibilityLabel={tr('Parent workspace folder')}
                  tooltip={textTooltip(() => shortcut(tr('Parent folder'), 'alt+up'))}
                  onPress={inputAction(back, { location: read.id })}
                />
                <SettingsButton
                  icon="folder"
                  label={tr('Locations')}
                  tone="quiet"
                  disabled={!read.trail.length}
                  accessibilityLabel={tr('Workspace locations')}
                  onPress={inputAction(back, { location: read.id, roots: true })}
                />
                <If when={ownTitleBar && localFilesystem()}>
                  <View style={{ flex: 1 }} />
                  <SettingsButton
                    icon="folder"
                    label={picking() ? tr('Opening folder…') : tr('Choose folder…')}
                    disabled={picking()}
                    accessibilityLabel={tr('Choose a folder on this computer')}
                    onPress={inputAction(chooseFolder, null)}
                  />
                </If>
              </View>
              <SettingsSearch
                label={tr('Search folders or paste a path')}
                autoFocus={platform.idiom !== 'phone' && platform.idiom !== 'pad'}
                value={query()}
                onFocus={() => searchFocused.set(true)}
                onBlur={() => searchFocused.set(false)}
                change={(text) => {
                  if (!owns(read)) return;
                  selected.set(0);
                  query.set(text);
                  list?.scrollToIndex({ index: 0, animated: false });
                }}
              />
              <List
                each={matches()}
                keyExtractor={(entry) => entry.path}
                ref={(node) => {
                  list = node;
                }}
                estimatedItemSize={32}
                header={() => (
                  <View style={{ gap: 2, paddingHorizontal: 4, paddingBottom: 8 }}>
                    <Text
                      style={{ color: C.text, ...captionTextStyle, fontWeight: fontWeights.medium }}
                    >
                      {read.trail.length
                        ? tr('Folder · {name}', { name: read.trail.at(-1)!.name })
                        : tr('Workspace locations')}
                    </Text>
                    <Text
                      style={[{ color: C.muted, ...menuDetailTextStyle }, { userSelect: 'text' }]}
                    >
                      {currentDirectory(read)?.path ??
                        read.trail.at(-1)?.path ??
                        (props.purpose === 'project'
                          ? tr('Open a location, then choose a project folder.')
                          : tr('Open a location, then choose a workspace folder.'))}
                    </Text>
                    <If when={matches().length > 0 && Boolean(error())}>
                      <InlineCallout
                        tone="danger"
                        message={error()}
                        action={{
                          label: tr('Retry folder'),
                          onPress: inputAction(retry, { location: read.id }),
                        }}
                        style={{ marginTop: 6 }}
                      />
                    </If>
                  </View>
                )}
                empty={status}
                footer={() => <If when={matches().length > 0 && loading()}>{status()}</If>}
                onLayout={({ bounds: frame }) => {
                  if (owns(read)) viewportHeight.set(frame.size.height);
                }}
                onLoadMore={() => {
                  void load(read);
                }}
                accessibilityLabel={tr('Workspace folders')}
                style={{ flex: 1, minHeight: 32 }}
              >
                {(entry) => (
                  <Button
                    disabled={!!error() && entry().kind !== 'path'}
                    accessibilityLabel={
                      entry().kind === 'folder'
                        ? tr('Browse folder {name}', { name: entry().name })
                        : tr('Open {path}', { path: entry().path })
                    }
                    tooltip={textTooltip(() => entry().path)}
                    selected={isSelected(entry())}
                    onPress={inputAction(browse, {
                      location: read.id,
                      path: entry().path,
                    })}
                    style={{
                      height: 32,
                      paddingHorizontal: 10,
                      borderRadius: radius(8),
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 10,
                      backgroundColor: isSelected(entry()) ? stateLayer('selected') : 'transparent',
                    }}
                    focusVisibleStyle={{ backgroundColor: stateLayer('hover') }}
                    disabledStyle={controlDisabledStyle}
                  >
                    <Icon
                      name={
                        entry().kind === 'recent' || entry().kind === 'path'
                          ? 'folderOpen'
                          : 'folder'
                      }
                      size={14}
                      color={C.secondary}
                    />
                    <Text
                      style={[
                        { flex: 1, color: C.text, fontSize: fontSizes.secondary },
                        { numberOfLines: 1 },
                      ]}
                    >
                      {entry().name}
                    </Text>
                    <Icon name="right" size={14} color={C.muted} />
                  </Button>
                )}
              </List>
              <DialogFooter>
                <SettingsButton label={tr('Cancel')} tone="quiet" onPress={dismiss} />
                <SettingsButton
                  label={props.purpose === 'project' ? tr('Add project') : tr('Use this folder')}
                  tone="primary"
                  disabled={!currentDirectory(read) || !!error()}
                  accessibilityLabel={
                    props.purpose === 'project'
                      ? tr('Add this project folder')
                      : tr('Use this workspace folder')
                  }
                  tooltip={textTooltip(() =>
                    shortcut(
                      props.purpose === 'project' ? tr('Add project') : tr('Use this folder'),
                      'mod+enter',
                    ),
                  )}
                  onPress={() => {
                    const dir = currentDirectory(read);
                    if (dir) choose({ location: read.id, path: dir.path });
                  }}
                />
              </DialogFooter>
            </View>
          );
        }}
      </Each>
    </ModalDialog>
  );
}
