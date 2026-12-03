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
  actionFocusStyle,
  textTooltip,
  fontSizes,
  fontWeights,
  captionTextStyle,
  menuDetailTextStyle,
} from './ui';
import { createText, errorText, message, UiError } from './text';
import { tr } from './locale';
import { batch, cleanup, computed, effect, inputAction, signal, Text, View, List } from 'nsh';
import { Input } from 'nsh/base';
import type { ListRef, Signal } from 'nsh';
import { Button } from 'nsh/base';
import { keymap } from 'nsh';
import { windowSize } from 'nsh';
import { host as shell } from 'nsh';
import { useHost } from './host';
import type { RootClient } from './rootClient';
import type {
  AgentDirectory,
  AgentDirectoryPage,
  AgentWorkspaceSelection,
  DirectoryRootSpec,
} from '../../../../packages/plugin-sdk/src/index.js';
import {
  C,
  inputBorderRadius,
  compact,
  controlStyle,
  controlHoverStyle,
  controlDisabledStyle,
  layered,
  quietFocusStyle,
  shortcut,
} from './ui';
import { InlineCallout, RegionEmptyError } from './Feedback';
import { Icon } from './Icon';
import { WorkspaceLocations } from './WorkspaceLocations';
import { dialogTop, ownTitleBar } from './chrome';
import { dialogCardStyle, WindowDialog } from './ModalDialog';
import { admitWorkspaceLocation } from './projectRegistration';

type Location = {
  id: number;
  trail: AgentDirectory[];
  page: Signal<AgentDirectoryPage | null>;
  entries: Signal<AgentDirectory[]>;
  reading: boolean;
};
type FolderAction = { location: number; path: string };

export function WorkspacePicker(props: {
  instance: number;
  current(): boolean;
  close(instance: number): boolean;
  create(workspace: AgentWorkspaceSelection, label?: string): Promise<void> | void;
  changed(): void;
  purpose?: 'workspace' | 'project';
  target?: {
    name: string;
    hostFs: boolean;
    manageLocations: boolean;
    query: RootClient['query'];
  };
}) {
  const host = useHost();
  const queryHost = props.target?.query ?? host.query;
  const localFilesystem = props.target?.hostFs ?? host.localFolderPicker !== false;
  const managing = signal(false);
  const picking = signal(false);
  const awaitingRoots = signal<DirectoryRootSpec[] | null>(null);
  let refreshTimer: ReturnType<typeof setTimeout> | undefined;
  let refreshSession = false;
  const sameRoots = (left: DirectoryRootSpec[], right: DirectoryRootSpec[]) =>
    left.length === right.length &&
    left.every(
      (root, index) => root.label === right[index]?.label && root.path === right[index]?.path,
    );
  const scheduleRefresh = (read: Location) => {
    clearTimeout(refreshTimer);
    refreshTimer = setTimeout(() => {
      if (owns(read) && awaitingRoots()) void load(read);
    }, 500);
  };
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
  let removeKeys = () => {};
  let removeSearchKeys = () => {};
  const owns = (read: Location) => alive && props.current() && !managing() && location() === read;
  const matches = computed(() => {
    const needle = query().trim().toLowerCase();
    return entries().filter((directory) => directory.name.toLowerCase().includes(needle));
  });
  const count = () => Math.max(1, Math.ceil(viewportHeight() / 32));
  const index = () => Math.min(selected(), Math.max(0, matches().length - 1));
  const isSelected = (directory: AgentDirectory) => {
    const row = matches()[index()];
    return !!row && row.path === directory.path;
  };
  const currentDirectory = (read = location()) => {
    const page = read.page();
    return page?.kind === 'children' ? page.directory : null;
  };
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
      if (page.kind === 'roots' && awaitingRoots()) {
        const published = page.roots.map((root) => ({ label: root.name, path: root.path }));
        if (!sameRoots(published, awaitingRoots()!)) {
          const desired = await host.query('settings', 'workspaceLocations', {});
          if (!owns(read)) return;
          if (desired) awaitingRoots.set(desired.roots);
          if (desired && !sameRoots(published, desired.roots)) {
            scheduleRefresh(read);
            return;
          }
        }
        awaitingRoots.set(null);
      }
      if (page.kind === 'roots' && refreshSession) {
        refreshSession = false;
        props.changed();
      }
      const rows = new Map(read.entries().map((entry) => [entry.path, entry]));
      for (const entry of page.kind === 'children' ? page.children : page.roots)
        rows.set(entry.path, entry);
      batch(() => {
        read.page.set(page);
        read.entries.set([...rows.values()]);
      });
    } catch (reason) {
      if (owns(read) && awaitingRoots()) scheduleRefresh(read);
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
  const browse = (action: FolderAction) => {
    const read = location();
    if (!owns(read) || action.location !== read.id || error()) return;
    const directory = read.entries().find((entry) => entry.path === action.path);
    if (directory) navigate([...read.trail, directory]);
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
  const choose = (action: FolderAction) => {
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
    if (props.close(props.instance))
      void props.create({ kind: 'directory', path: directory.path }, directory.path);
  };
  /** Chooses the workspace with the system's folder dialog (the desktop window's). */
  const chooseFolder = () => {
    if (!alive || !props.current() || picking() || managing()) return;
    picking.set(true);
    error.set('');
    void (async () => {
      try {
        // The dialog stays open as long as the user needs it.
        const path: string | null = await shell.call('workspace.chooseFolder', {}, { timeout: 0 });
        if (!path || !alive || !props.current()) return;
        const resolved = await admitWorkspaceLocation(host, path);
        if (alive && props.close(props.instance))
          void props.create({ kind: 'directory', path: resolved }, path);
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
    if (next >= matches().length - 2) void load();
  };
  const activate = (read: Location) => {
    if (!owns(read)) return;
    const directory = matches()[index()];
    if (directory) browse({ location: read.id, path: directory.path });
  };
  effect(() => {
    if (!awaitingRoots() && !loading() && !error() && matches().length < count()) void load();
  });
  cleanup(() => {
    alive = false;
    clearTimeout(refreshTimer);
    removeKeys();
    removeSearchKeys();
  });
  void load();
  return (
    <WindowDialog
      animation="none"
      closeOnEscape={!managing()}
      closeOnBackdropPress={!managing()}
      closeOnSwipe={!managing()}
      onOpenChange={() => {
        if (!managing()) props.close(props.instance);
      }}
      style={{
        flex: 1,
        justifyContent: 'center',
        alignItems: 'center',
        backgroundColor: C.scrim,
        padding: 16,
        paddingTop: dialogTop(16),
      }}
    >
      <If when={managing()}>
        <WorkspaceLocations
          close={(roots) =>
            batch(() => {
              refreshSession = true;
              awaitingRoots.set(roots);
              managing.set(false);
              navigate([]);
            })
          }
        />
      </If>
      <Each of={managing() ? [] : [location().id]} key={(id: number) => id}>
        {() => {
          const read = location();
          const status = () => (
            <If
              when={Boolean(error()) && !matches().length}
              else={
                <View style={{ gap: 8, padding: 12 }}>
                  <If when={awaitingRoots()}>
                    <Text style={{ color: C.muted, ...captionTextStyle }}>
                      {tr('Locations saved. Waiting for the Host to apply them…')}
                    </Text>
                  </If>
                  <If when={loading() && !awaitingRoots()}>
                    <Text style={{ color: C.muted, ...captionTextStyle }}>
                      {tr('Loading folders…')}
                    </Text>
                  </If>
                  <If when={!awaitingRoots() && !loading() && !error() && !matches().length}>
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
                title={error()}
                retry={inputAction(retry, { location: read.id })}
                retryLabel={tr('Retry folder')}
              />
            </If>
          );
          return (
            <View
              ref={(node) => {
                removeKeys();
                const unbind = [
                  keymap.bind('alt+up', () => back({ location: read.id }), {
                    when: 'always',
                    within: node,
                  }),
                  keymap.bind('mod+enter', () => chooseCurrent(read), {
                    when: 'always',
                    within: node,
                  }),
                ];
                removeKeys = () => unbind.forEach((remove) => remove());
              }}
              style={{
                width: '100%',
                maxWidth: 720,
                flex: 1,
                minHeight: 0,
                maxHeight: Math.min(500, windowSize().height - 32),
                ...dialogCardStyle(),
              }}
            >
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 12,
                  paddingHorizontal: 16,
                  paddingTop: 12,
                  paddingBottom: 8,
                }}
              >
                <Icon name="folder" color={C.secondary} />
                <Text
                  style={{
                    flex: 1,
                    color: C.text,
                    fontSize: fontSizes.title,
                    lineHeight: 24,
                    fontWeight: fontWeights.semibold,
                  }}
                >
                  {props.purpose === 'project'
                    ? tr('Add project')
                    : props.target
                      ? tr('Choose workspace on {computer}', { computer: props.target.name })
                      : tr('Choose workspace')}
                </Text>
                <Button
                  accessibilityLabel={tr('Close workspace picker')}
                  tooltip={textTooltip(() => tr('Close · Esc'))}
                  onPress={inputAction(props.close, props.instance)}
                  style={{
                    ...controlStyle(),
                    width: 32,
                    paddingHorizontal: 8,
                    alignItems: 'center',
                  }}
                  hoverStyle={controlHoverStyle()}
                  focusStyle={quietFocusStyle()}
                  disabledStyle={controlDisabledStyle}
                >
                  <Icon name="close" color={C.muted} />
                </Button>
              </View>
              <View
                style={{ flexDirection: 'row', gap: 8, paddingHorizontal: 16, paddingBottom: 8 }}
              >
                <Button
                  disabled={!read.trail.length}
                  accessibilityLabel={tr('Parent workspace folder')}
                  tooltip={textTooltip(() => shortcut(tr('Parent folder'), 'alt+up'))}
                  onPress={inputAction(back, { location: read.id })}
                  style={{ ...controlStyle(), flexDirection: 'row', alignItems: 'center', gap: 8 }}
                  hoverStyle={controlHoverStyle()}
                  focusStyle={quietFocusStyle()}
                  disabledStyle={controlDisabledStyle}
                >
                  <Icon name="back" color={C.secondary} />
                  <Text style={{ color: C.secondary, fontSize: fontSizes.secondary }}>
                    {tr('Parent')}
                  </Text>
                </Button>
                <Button
                  disabled={!read.trail.length}
                  accessibilityLabel={tr('Workspace locations')}
                  onPress={inputAction(back, { location: read.id, roots: true })}
                  style={{ ...controlStyle(), flexDirection: 'row', alignItems: 'center', gap: 8 }}
                  hoverStyle={controlHoverStyle()}
                  focusStyle={quietFocusStyle()}
                  disabledStyle={controlDisabledStyle}
                >
                  <Icon name="folder" color={C.secondary} />
                  <Text style={{ color: C.secondary, fontSize: fontSizes.secondary }}>
                    {tr('Locations')}
                  </Text>
                </Button>
                <If when={props.target?.manageLocations ?? true}>
                  <Button
                    accessibilityLabel={tr('Manage workspace locations')}
                    onPress={inputAction(() => {
                      removeKeys();
                      removeSearchKeys();
                      managing.set(true);
                    }, null)}
                    style={controlStyle()}
                    hoverStyle={controlHoverStyle()}
                    focusStyle={quietFocusStyle()}
                    disabledStyle={controlDisabledStyle}
                  >
                    <Text style={{ color: C.accentText, fontSize: fontSizes.secondary }}>
                      {tr('Manage locations')}
                    </Text>
                  </Button>
                </If>
                <If when={ownTitleBar && localFilesystem}>
                  <View style={{ flex: 1 }} />
                  <Button
                    disabled={picking()}
                    accessibilityLabel={tr('Choose a folder on this computer')}
                    onPress={inputAction(chooseFolder, null)}
                    style={{
                      ...controlStyle(),
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 8,
                    }}
                    hoverStyle={controlHoverStyle()}
                    focusStyle={quietFocusStyle()}
                    disabledStyle={controlDisabledStyle}
                  >
                    <Icon name="folder" color={C.accentText} />
                    <Text style={{ color: C.accentText, fontSize: fontSizes.secondary }}>
                      {picking() ? tr('Opening folder…') : tr('Choose folder…')}
                    </Text>
                  </Button>
                </If>
              </View>
              <View style={{ paddingHorizontal: 16, paddingBottom: 12 }}>
                <Input
                  ref={(node) => {
                    removeSearchKeys();
                    const unbind = [
                      keymap.bind('up', () => move(read, -1), {
                        when: 'always',
                        repeat: true,
                        within: node,
                      }),
                      keymap.bind('down', () => move(read, 1), {
                        when: 'always',
                        repeat: true,
                        within: node,
                      }),
                      keymap.bind('enter', () => activate(read), { when: 'always', within: node }),
                      keymap.bind('escape', () => props.close(props.instance), {
                        when: 'always',
                        within: node,
                      }),
                    ];
                    removeSearchKeys = () => unbind.forEach((remove) => remove());
                  }}
                  autoFocus
                  accessibilityLabel={tr('Search workspace folders')}
                  value={query()}
                  onChange={({ value: text }) => {
                    if (!owns(read)) return;
                    selected.set(0);
                    query.set(text);
                    list?.scrollToIndex({ index: 0, animated: false });
                  }}
                  placeholder={tr('Search workspaces…')}
                  style={{
                    placeholderColor: C.muted,
                    color: C.text,
                    height: compact() ? 32 : 40,
                    backgroundColor: C.background,
                    borderRadius: inputBorderRadius(),
                    paddingHorizontal: 12,
                    fontSize: fontSizes.body,
                  }}
                />
              </View>
              <List
                each={matches()}
                keyExtractor={(entry) => entry.path}
                ref={(node) => {
                  list = node;
                }}
                estimatedItemSize={32}
                header={() => (
                  <View style={{ gap: 4, paddingHorizontal: 16, paddingBottom: 12 }}>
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
                    disabled={!!error()}
                    accessibilityLabel={tr('Browse folder {name}', { name: entry().name })}
                    tooltip={textTooltip(() => entry().path)}
                    selected={isSelected(entry())}
                    onPress={inputAction(browse, {
                      location: read.id,
                      path: entry().path,
                    })}
                    style={{
                      height: 32,
                      paddingHorizontal: 16,
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 12,
                      backgroundColor: isSelected(entry())
                        ? layered(C.surface, 'selected')
                        : C.surface,
                    }}
                    hoverStyle={{ backgroundColor: layered(C.surface, 'hover') }}
                    focusStyle={{ backgroundColor: layered(C.surface, 'hover') }}
                    disabledStyle={controlDisabledStyle}
                  >
                    <Icon name="folder" color={C.muted} />
                    <Text
                      style={[
                        { flex: 1, color: C.text, fontSize: fontSizes.secondary },
                        { numberOfLines: 1 },
                      ]}
                    >
                      {entry().name}
                    </Text>
                    <Icon name="right" color={C.muted} />
                  </Button>
                )}
              </List>
              <View
                style={{
                  flexDirection: 'row',
                  justifyContent: 'flex-end',
                  paddingHorizontal: 16,
                  paddingVertical: 12,
                  borderTopWidth: 1,
                  borderTopColor: C.lineSoft,
                }}
              >
                <Button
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
                  onPress={
                    currentDirectory(read)
                      ? inputAction(choose, {
                          location: read.id,
                          path: currentDirectory(read)!.path,
                        })
                      : undefined
                  }
                  style={{ ...controlStyle(), backgroundColor: C.action }}
                  hoverStyle={{ backgroundColor: C.actionHover }}
                  focusStyle={actionFocusStyle()}
                  disabledStyle={controlDisabledStyle}
                >
                  <Text
                    style={{
                      color: currentDirectory(read) && !error() ? C.onAction : C.muted,
                      ...captionTextStyle,
                      fontWeight: fontWeights.medium,
                    }}
                  >
                    {props.purpose === 'project' ? tr('Add project') : tr('Use this folder')}
                  </Text>
                </Button>
              </View>
            </View>
          );
        }}
      </Each>
    </WindowDialog>
  );
}
