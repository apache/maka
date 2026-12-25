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
  quietActiveStyle,
  textTooltip,
  fontSizes,
  fontWeights,
  captionTextStyle,
  menuDetailTextStyle,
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
import { WorkbenchInput as Input } from './WorkbenchInput';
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
import {
  C,
  inputBorderRadius,
  compact,
  controlStyle,
  controlHoverStyle,
  controlDisabledStyle,
  lineWidth,
  shortcut,
  stateLayer,
} from './ui';
import { InlineCallout, RegionEmptyError } from './Feedback';
import { Icon } from './Icon';
import { dialogTop, ownTitleBar } from './chrome';
import { dialogCardStyle, dialogMotionProps, WindowDialog } from './ModalDialog';

type Location = {
  id: number;
  trail: AgentDirectory[];
  page: Signal<AgentDirectoryPage | null>;
  entries: Signal<AgentDirectory[]>;
  reading: boolean;
};
type BrowseAction = { location: number; name: string };
type FolderAction = { location: number; path: string };

export type WorkspacePickerTarget = {
  rootId: string;
  name: string;
  kind: 'local' | 'wsl' | 'remote';
  hostFs: boolean;
  wslDistro?: string | null;
  query: RootClient['query'];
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
  const matches = computed(() => {
    const needle = query().trim().toLowerCase();
    return entries().filter((directory) => directory.name.toLowerCase().includes(needle));
  });
  const count = () => Math.max(1, Math.ceil(viewportHeight() / 32));
  const index = () => Math.min(selected(), Math.max(0, matches().length - 1));
  const isSelected = (directory: AgentDirectory) => {
    const row = matches()[index()];
    return !!row && row.name === directory.name;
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
  const browse = (action: BrowseAction) => {
    const read = location();
    if (!owns(read) || action.location !== read.id || error()) return;
    const directory = read.entries().find((entry) => entry.name === action.name);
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
  const open = signal(true);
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
    if (props.close(props.instance))
      void props.create({ kind: 'directory', path: directory.path }, directory.path, targetRootId);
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
        if (props.close(props.instance))
          void props.create({ kind: 'directory', path }, path, targetRootId);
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
    if (!untracked(open) || !owns(read)) return;
    const directory = matches()[index()];
    if (directory) browse({ location: read.id, name: directory.name });
  };
  effect(() => {
    if (!loading() && !error() && matches().length < count()) void load();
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
    <WindowDialog
      open={open()}
      {...dialogMotionProps()}
      closeOnEscape
      closeOnBackdropPress
      closeOnSwipe
      onOpenChange={({ open: next }) => {
        if (!next) dismiss();
      }}
      onClose={() => {
        props.close(props.instance);
      }}
      backdropStyle={platform.idiom === 'terminal' ? undefined : { backgroundColor: C.scrim }}
      style={{
        flex: 1,
        justifyContent: 'center',
        alignItems: 'center',
        padding: 16,
        paddingTop: dialogTop(16),
        ...(platform.idiom === 'terminal'
          ? { backgroundColor: C.scrim }
          : { pointerEvents: 'box-none' }),
      }}
    >
      <Each of={[location().id]} key={(id: number) => id}>
        {() => {
          const read = location();
          const status = () => (
            <If
              when={Boolean(error()) && !matches().length}
              else={
                <View style={{ gap: 8, padding: 12 }}>
                  <If when={loading()}>
                    <Text style={{ color: C.muted, ...captionTextStyle }}>
                      {tr('Loading folders…')}
                    </Text>
                  </If>
                  <If when={!loading() && !error() && !matches().length}>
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
                    : activeTarget() && !props.targets
                      ? tr('Choose workspace on {computer}', { computer: activeTarget()!.name })
                      : tr('Choose workspace')}
                </Text>
                <Button
                  accessibilityLabel={tr('Close workspace picker')}
                  tooltip={textTooltip(() => tr('Close · Esc'))}
                  onPress={dismiss}
                  style={{
                    ...controlStyle(),
                    width: 32,
                    paddingHorizontal: 8,
                    alignItems: 'center',
                  }}
                  disabledStyle={controlDisabledStyle}
                >
                  <Icon name="close" color={C.muted} />
                </Button>
              </View>
              <If when={(props.targets?.length ?? 0) > 1}>
                <View
                  style={{
                    flexDirection: 'row',
                    flexWrap: 'wrap',
                    gap: 6,
                    paddingHorizontal: 16,
                    paddingBottom: 8,
                  }}
                >
                  <Each of={props.targets ?? []} key={(item) => item.rootId}>
                    {(item) => {
                      const active = () => selectedTargetId() === item().rootId;
                      return (
                        <Button
                          accessibilityLabel={item().name}
                          selected={active()}
                          onPress={() => {
                            if (selectedTargetId() === item().rootId) return;
                            selectedTargetId.set(item().rootId);
                            navigate([]);
                          }}
                          style={{
                            ...controlStyle(),
                            height: 28,
                            paddingHorizontal: 10,
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 6,
                            backgroundColor: active() ? stateLayer('selected') : 'transparent',
                            borderColor: active() ? C.accent : C.line,
                          }}
                          surface="subtle"
                          disabledStyle={controlDisabledStyle}
                        >
                          <Icon
                            name={
                              item().kind === 'wsl'
                                ? 'terminal'
                                : item().kind === 'remote'
                                  ? 'globe'
                                  : 'app'
                            }
                            size={13}
                            color={active() ? C.text : C.secondary}
                          />
                          <Text
                            style={{
                              fontSize: fontSizes.small,
                              fontWeight: active() ? fontWeights.medium : fontWeights.regular,
                              color: active() ? C.text : C.secondary,
                            }}
                          >
                            {item().kind === 'local' ? tr('This computer') : item().name}
                          </Text>
                        </Button>
                      );
                    }}
                  </Each>
                </View>
              </If>
              <View
                style={{ flexDirection: 'row', gap: 8, paddingHorizontal: 16, paddingBottom: 8 }}
              >
                <Button
                  disabled={!read.trail.length}
                  accessibilityLabel={tr('Parent workspace folder')}
                  tooltip={textTooltip(() => shortcut(tr('Parent folder'), 'alt+up'))}
                  onPress={inputAction(back, { location: read.id })}
                  style={{ ...controlStyle(), flexDirection: 'row', alignItems: 'center', gap: 8 }}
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
                  disabledStyle={controlDisabledStyle}
                >
                  <Icon name="folder" color={C.secondary} />
                  <Text style={{ color: C.secondary, fontSize: fontSizes.secondary }}>
                    {tr('Locations')}
                  </Text>
                </Button>
                <If when={ownTitleBar && localFilesystem()}>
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
                  onFocus={() => searchFocused.set(true)}
                  onBlur={() => searchFocused.set(false)}
                  autoFocus={platform.idiom !== 'phone' && platform.idiom !== 'pad'}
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
                    borderWidth: lineWidth(),
                    borderColor: C.line,
                    borderRadius: inputBorderRadius(),
                    paddingHorizontal: 12,
                    fontSize: fontSizes.body,
                  }}
                  focusStyle={{ borderColor: C.accent }}
                />
              </View>
              <List
                each={matches()}
                keyExtractor={(entry) => entry.name}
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
                      name: entry().name,
                    })}
                    style={{
                      height: 32,
                      paddingHorizontal: 16,
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 12,
                      backgroundColor: isSelected(entry()) ? stateLayer('selected') : 'transparent',
                    }}
                    focusVisibleStyle={{ backgroundColor: stateLayer('hover') }}
                    disabledStyle={controlDisabledStyle}
                  >
                    <Icon name="folder" color={C.secondary} />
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
                  alignItems: 'center',
                  gap: 8,
                  paddingHorizontal: 16,
                  paddingVertical: 12,
                  borderTopWidth: 1,
                  borderTopColor: C.lineSoft,
                }}
              >
                <Button
                  accessibilityLabel={tr('Cancel')}
                  onPress={dismiss}
                  style={controlStyle()}
                  hoverStyle={controlHoverStyle()}
                  activeStyle={quietActiveStyle()}
                >
                  <Text style={{ color: C.secondary, ...captionTextStyle }}>{tr('Cancel')}</Text>
                </Button>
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
                  surface="action"
                  disabledStyle={controlDisabledStyle}
                >
                  <Text
                    style={{
                      color:
                        platform.idiom === 'terminal' && (!currentDirectory(read) || !!error())
                          ? C.muted
                          : C.onAction,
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
