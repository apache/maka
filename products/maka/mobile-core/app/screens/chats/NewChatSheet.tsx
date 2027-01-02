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
  batch,
  cleanup,
  computed,
  effect,
  platform,
  untracked,
  Scroll,
  signal,
  Text,
  View,
  token,
  type InputRef,
  type Signal,
} from 'nsh';
import { Input, MenuButton, type MenuButtonItem } from 'nsh/base';
import { SegmentedControl } from 'nsh-system-controls';
import { hasAgentEndpoint, MutationRejected, type AgentWorkspaceSelection } from '../../bridge';
import { tr } from '../../locale';
import {
  activeHostInfo,
  connectedHosts,
  hostById,
  savedHosts,
  selectedScopeRootId,
} from '../../state/hostPool';
import { hapticNotification, hapticSelection } from '../../state/preferences';
import {
  createHostSession,
  hostBakaWorkItems,
  roomInviteCandidates,
  spawnRoomMember,
  manageRoom,
  listHostDirectoryRoots,
  listHostProjects,
  type RoomMemberAttempt,
  type ScopedSession,
} from '../../state/sessions';
import type { RoleSummary } from '../../state/settings/roles';
import { settingsRpc } from '../../state/settings/rpc';
import { SettingChoice } from '../settings/SettingsForm';
import { spacing, type } from '../../theme/tokens';
import {
  ActionButton,
  BannerNotice,
  GroupRow,
  Icon,
  InsetGroup,
  SearchField,
  StatusDot,
} from '../../ui';
import { confirmDiscard } from '../../ui/SheetHeader';
import { ConversationSheet } from './ChatSheet';

export interface WorkspaceOption {
  id: string;
  label: string;
  subtitle: string;
  selection: AgentWorkspaceSelection;
}

export function buildNewChatWorkspaceOptions(
  projects: readonly { reference: { id: string }; name: string; path: string }[],
  roots: readonly { name: string; path: string }[],
): WorkspaceOption[] {
  const homeRoot = roots.find((root) => root.name === '~' && root.path.length > 0) ?? null;
  const projectOptions: WorkspaceOption[] = projects.map((project) => ({
    id: 'proj:' + project.reference.id,
    label: project.name,
    subtitle: project.path,
    selection: { kind: 'project', projectId: project.reference.id, path: project.path },
  }));
  const opts: WorkspaceOption[] = [];
  const seenPaths = new Set<string>();
  if (homeRoot) {
    const homeProject = projectOptions.find((option) => option.subtitle === homeRoot.path);
    opts.push(
      homeProject ?? {
        id: 'dir:' + homeRoot.path,
        label: homeRoot.name,
        subtitle: homeRoot.path,
        selection: { kind: 'directory', path: homeRoot.path },
      },
    );
    seenPaths.add(homeRoot.path);
  }
  for (const option of projectOptions) {
    if (!seenPaths.has(option.subtitle)) {
      opts.push(option);
      seenPaths.add(option.subtitle);
    }
  }
  for (const root of roots) {
    if (root.path.length > 0 && !seenPaths.has(root.path)) {
      opts.push({
        id: 'dir:' + root.path,
        label: root.name,
        subtitle: root.path,
        selection: { kind: 'directory', path: root.path },
      });
      seenPaths.add(root.path);
    }
  }
  return opts;
}

export async function workspaceOptions(rootId: string, current: () => boolean) {
  const [projects, roots] = await Promise.all([
    listHostProjects(rootId, current),
    listHostDirectoryRoots(rootId),
  ]);
  return buildNewChatWorkspaceOptions(projects, roots);
}

type CreateInput = Omit<Parameters<typeof createHostSession>[0], 'generation' | 'operationId'>;

let lastUsedRootId: string | undefined;

export function NewChatSheet(props: {
  preferredRootId?: string;
  directTask?: { rootId: string; sessionId: string };
  open: boolean;
  onClose: () => void;
  onCreated: (session: ScopedSession) => void;
}) {
  const targetRootId = signal('');
  let initialRootId = '';
  const modeIndex = signal(0);
  const title = signal('');
  const workspaces = signal<WorkspaceOption[]>([]);
  const selectedWorkspaceId = signal('');
  const advanced = signal(false);
  const selectedWorkspace = computed(() =>
    workspaces().find((w) => w.id === selectedWorkspaceId()),
  );
  const roles = signal<RoleSummary[]>([]);
  const selectedRoleSlug = signal('');
  const selectedRole = computed(() => roles().find((role) => role.slug === selectedRoleSlug()));
  const hasRoleChoice = () => roles().length > 0 || !!selectedRoleSlug();
  const memberIds = signal<string[]>([]);
  const createdRoom = signal<ScopedSession | null>(null);
  let titleInput: InputRef | undefined;
  type InitialMember = { sessionId: string } | RoomMemberAttempt;
  const submission = signal<{
    input: CreateInput;
    operationId: string;
    members: InitialMember[];
  } | null>(null);
  const readyGeneration = signal<number | null>(null);
  const ready = () =>
    readyGeneration() !== null && readyGeneration() === activeHostInfo(targetRootId())?.generation;
  const loadingWorkspaces = signal(false);
  const loadingRoles = signal(false);
  const creating = signal(false);
  const error = signal<string | null>(null);
  const eligibleHosts = () =>
    connectedHosts().filter(({ connection }) => hasAgentEndpoint(connection));
  const eligible = (id: string) => eligibleHosts().some(({ host }) => host.rootId === id);
  function edit<T>(field: Signal<T>, onChange?: () => void) {
    return (value: T) => {
      if (creating() || createdRoom() || field() === value) return;
      submission.set(null);
      field.set(value);
      onChange?.();
    };
  }
  const changeRoot = edit(targetRootId, hapticSelection);
  const changeMode = edit(modeIndex, hapticSelection);
  const changeWorkspace = edit(selectedWorkspaceId, () => {
    selectedRoleSlug.set('');
    hapticSelection();
  });
  const changeRole = edit(selectedRoleSlug);
  const changeMembers = edit(memberIds);
  const changeTitle = edit(title);

  effect(() => {
    if (!props.open || targetRootId()) return;
    if (props.directTask) {
      initialRootId = props.directTask.rootId;
      targetRootId.set(initialRootId);
      return;
    }
    const scope = untracked(selectedScopeRootId);
    const hosts = eligibleHosts();
    const preferred =
      hosts.find(({ host }) => host.rootId === props.preferredRootId) ??
      hosts.find(({ host }) => host.rootId === scope) ??
      hosts.find(({ host }) => host.rootId === lastUsedRootId) ??
      hosts[0];
    if (!preferred) return;
    initialRootId = preferred.host.rootId;
    targetRootId.set(initialRootId);
  });
  effect(() => {
    const rootId = targetRootId();
    const generation = activeHostInfo(rootId)?.generation;
    if (!props.open || !rootId || generation === undefined) return;
    let cancelled = false;
    cleanup(() => {
      cancelled = true;
    });
    error.set(null);
    if (!props.directTask) {
      workspaces.set([]);
      selectedWorkspaceId.set('');
    }
    loadingWorkspaces.set(true);
    readyGeneration.set(null);
    const current = () => !cancelled && generation === activeHostInfo(rootId)?.generation;
    void workspaceOptions(rootId, current)
      .then((opts) => {
        if (!current()) return;
        batch(() => {
          if (!opts.some((option) => option.id === selectedWorkspaceId())) {
            selectedRoleSlug.set('');
            selectedWorkspaceId.set(opts[0]?.id ?? '');
          }
          workspaces.set(opts);
        });
        readyGeneration.set(generation);
      })
      .catch((cause) => {
        if (!cancelled) error.set(cause instanceof Error ? cause.message : String(cause));
      })
      .finally(() => {
        if (!cancelled) loadingWorkspaces.set(false);
      });
  });
  effect(() => {
    const rootId = targetRootId();
    const workspace = selectedWorkspace()?.selection;
    roles.set([]);
    if (!props.directTask) selectedRoleSlug.set('');
    memberIds.set([]);
    loadingRoles.set(false);
    if (!props.open || !rootId || !workspace) return;
    let cancelled = false;
    cleanup(() => {
      cancelled = true;
    });
    loadingRoles.set(true);
    void settingsRpc(rootId)
      .query('agent', 'roles', { workspace })
      .then((res) => {
        if (!cancelled) {
          roles.set(
            res.roles.filter((row) => !row.overridden && row.availability.kind === 'available'),
          );
        }
      })
      .catch((cause) => {
        if (!cancelled) error.set(cause instanceof Error ? cause.message : String(cause));
      })
      .finally(() => {
        if (!cancelled) loadingRoles.set(false);
      });
  });

  const selectedHostName = () => hostById(targetRootId())?.hostName ?? tr('Offline');
  const hostMenuItems = (): MenuButtonItem[] =>
    savedHosts().map((host) => ({
      id: host.rootId,
      label: host.hostName,
      checked: host.rootId === targetRootId(),
      singleSelection: true,
      disabled: !eligible(host.rootId),
    }));
  const invite = roomInviteCandidates(() =>
    props.open && modeIndex() === 1 ? targetRootId() : undefined,
  );
  const candidates = computed(() => [
    ...roles().map((role) => ({
      id: 'role:' + role.slug,
      title: role.name,
      subtitle:
        [
          role.backendDisplay
            ? [role.backendDisplay.label, role.backendDisplay.hostName].filter(Boolean).join(' · ')
            : tr('Follow default'),
          role.permissions === 'read_only'
            ? tr('Read-only')
            : role.permissions === 'workspace_write'
              ? tr('Workspace write')
              : tr('This agent will run with full access.'),
          role.workspace === 'worktree' ? tr('Worktree') : null,
        ]
          .filter(Boolean)
          .join(' · ') || undefined,
    })),
    ...invite.agents().map((session) => ({
      id: 'session:' + session.id,
      title: session.title,
      subtitle: [session.homeRoomTitle, session.appliedRole?.name].filter(Boolean).join(' · '),
    })),
  ]);
  const clearForm = () => {
    batch(() => {
      submission.set(null);
      initialRootId = '';
      targetRootId.set('');
      createdRoom.set(null);
      creating.set(false);
      title.set('');
      modeIndex.set(0);
      advanced.set(false);
      workspaces.set([]);
      selectedWorkspaceId.set('');
      roles.set([]);
      selectedRoleSlug.set('');
      invite.query.set('');
      memberIds.set([]);
      readyGeneration.set(null);
      loadingWorkspaces.set(false);
      loadingRoles.set(false);
      error.set(null);
    });
  };
  const reset = () => {
    clearForm();
    props.onClose();
  };
  effect(() => {
    if (!props.open) untracked(clearForm);
  });
  const dirty = () =>
    targetRootId() !== initialRootId ||
    !!title().trim() ||
    modeIndex() !== 0 ||
    selectedRoleSlug() !== '' ||
    (!!selectedWorkspaceId() && selectedWorkspaceId() !== workspaces()[0]?.id);
  let discardPending = false;
  const close = async () => {
    if (creating() || discardPending) return;
    if (!createdRoom() && dirty()) {
      discardPending = true;
      try {
        if (!(await confirmDiscard())) return;
      } finally {
        discardPending = false;
      }
    }
    reset();
  };
  const finish = (created: ScopedSession) => {
    lastUsedRootId = created.rootId;
    reset();
    props.onCreated(created);
  };

  const createInput = (): CreateInput | null => {
    const isRoom = modeIndex() === 1;
    const role = isRoom ? null : selectedRole();
    if (!isRoom && selectedRoleSlug() && !role) return null;
    const picked = selectedWorkspace();
    if (!picked) return null;
    const workspace: AgentWorkspaceSelection =
      role?.workspace === 'worktree' &&
      (picked.selection.kind === 'directory' || picked.selection.kind === 'project')
        ? { kind: 'isolated_git', path: picked.selection.path }
        : picked.selection;
    const cleanTitle = title().trim();
    return {
      rootId: targetRootId(),
      kind: isRoom ? 'room' : 'agent',
      title: cleanTitle || (isRoom ? tr('New Room') : (role?.name ?? tr('New Chat'))),
      automaticTitle: !isRoom && !cleanTitle,
      ...(props.directTask ? { bakaWorkMode: 'direct' as const } : {}),
      workspace,
      role: role?.slug ?? null,
      roleLocation: role?.location ?? null,
    };
  };
  const canCreate = () =>
    !creating() &&
    (!props.directTask ||
      (targetRootId() === props.directTask.rootId &&
        hostBakaWorkItems(props.directTask.rootId)?.sessionId === props.directTask.sessionId &&
        !!title().trim())) &&
    eligible(targetRootId()) &&
    !loadingWorkspaces() &&
    (modeIndex() === 0 || !loadingRoles()) &&
    ready() &&
    (submission() !== null || createInput() !== null);

  const createLabel = () => {
    if (creating()) return tr('Creating…');
    if (createdRoom()) return tr('Open Conversation');
    if (props.directTask) return tr('New Task');
    if (savedHosts().length <= 1) return modeIndex() === 1 ? tr('Create Room') : tr('Start Chat');
    return modeIndex() === 1
      ? tr('Create Room on {name}', { name: selectedHostName() })
      : tr('Start Chat on {name}', { name: selectedHostName() });
  };

  const handleCreate = async () => {
    if (!canCreate()) return;
    if (props.directTask || modeIndex() === 1 || advanced()) titleInput?.blur();
    const generation = readyGeneration()!;
    // The journal matches the original input even if the Host's choices reload.
    const attempt = submission() ?? {
      input: createInput()!,
      operationId: crypto.randomUUID(),
      members: (modeIndex() === 1 ? memberIds() : []).map(
        (id): InitialMember =>
          id.startsWith('session:')
            ? { sessionId: id.slice(8) }
            : {
                role: roles().find((role) => role.slug === id.slice(5))!,
                operationId: crypto.randomUUID(),
              },
      ),
    };
    submission.set(attempt);
    const isCurrent = () => submission() === attempt;
    const { rootId, kind } = attempt.input;

    creating.set(true);
    error.set(null);
    try {
      const created =
        createdRoom() ??
        (await createHostSession({
          ...attempt.input,
          generation,
          operationId: attempt.operationId,
        }));
      if (!isCurrent()) return;
      if (kind === 'room' && attempt.members.length) {
        createdRoom.set(created);
        const sessionIds: string[] = [];
        for (const member of attempt.members) {
          const memberId =
            'role' in member
              ? await spawnRoomMember(created, generation, member)
              : member.sessionId;
          if (!isCurrent()) return;
          sessionIds.push(memberId);
        }
        await manageRoom(rootId, generation, created.session.id, {
          kind: 'add_members',
          memberSessionIds: sessionIds,
        });
        if (!isCurrent()) return;
      }
      if (props.open && activeHostInfo(rootId)?.generation === generation)
        hapticNotification('success');
      finish(created);
    } catch (cause) {
      if (!isCurrent()) return;
      if (props.open && activeHostInfo(rootId)?.generation === generation)
        hapticNotification('error');
      batch(() => {
        if (!createdRoom() && cause instanceof MutationRejected) submission.set(null);
        error.set(cause instanceof Error ? cause.message : String(cause));
        creating.set(false);
      });
    } finally {
      if (isCurrent()) creating.set(false);
    }
  };

  const titleField = () => (
    <InsetGroup elevated header={props.directTask ? tr('Task name') : tr('Title (optional)')}>
      <View style={{ paddingHorizontal: 16, paddingVertical: platform.os === 'ios' ? 0 : 10 }}>
        <Input
          ref={(ref) => (titleInput = ref)}
          returnKeyType={platform.os === 'ios' ? 'done' : undefined}
          accessibilityLabel={props.directTask ? tr('Task name') : tr('Conversation title')}
          disabled={creating() || !!createdRoom()}
          value={title()}
          placeholder={
            props.directTask
              ? undefined
              : modeIndex() === 1
                ? tr('Name this room')
                : tr('Leave blank for automatic title')
          }
          onChange={({ value }) => changeTitle(value)}
          style={{
            minHeight: spacing.rowMinHeight,
            ...type.body,
            color: token('foreground'),
            placeholderColor: token('glass-muted'),
            backgroundColor: 'transparent',
          }}
        />
      </View>
    </InsetGroup>
  );
  return (
    <ConversationSheet
      open={props.open}
      title={
        props.directTask ? tr('New Task') : modeIndex() === 1 ? tr('New Room') : tr('New Chat')
      }
      formAction={{ title: tr('Cancel'), onPress: close }}
      confirm={{
        title: creating()
          ? '…'
          : createdRoom()
            ? tr('Open')
            : props.directTask || modeIndex() === 1
              ? tr('Create')
              : tr('Start'),
        accessibilityLabel: createLabel(),
        disabled: creating() || (!createdRoom() && !canCreate()),
        onPress: () => {
          if (creating()) return;
          const room = createdRoom();
          if (room) finish(room);
          else void handleCreate();
        },
      }}
      busy={creating()}
      preventDismiss={dirty() || !!createdRoom()}
      onCancel={() => {
        if (props.open && !createdRoom() && dirty()) void close();
      }}
      onClose={reset}
    >
      <Scroll
        testID="new-chat-form"
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{ paddingTop: 8, paddingBottom: 'calc(env(safe-area-inset-bottom) + 12px)' }}
        keyboardDismissMode="interactive"
        keyboardShouldPersistTaps="handled"
      >
        <If when={!props.directTask}>
          <View
            style={{
              paddingHorizontal: spacing.pageX,
              marginBottom: spacing.sectionGap,
            }}
          >
            <If
              when={platform.os === 'ios'}
              else={
                <View
                  style={{
                    flexDirection: 'row',
                    backgroundColor: token('surface-muted'),
                    borderRadius: 10,
                    padding: 3,
                    gap: 4,
                  }}
                >
                  <View
                    role="button"
                    accessibilityLabel={tr('Chat')}
                    onPress={() => changeMode(0)}
                    style={{
                      flex: 1,
                      minHeight: spacing.rowMinHeight,
                      borderRadius: 8,
                      backgroundColor: modeIndex() === 0 ? token('surface') : 'transparent',
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Text style={{ ...type.subheadlineMedium, color: token('foreground') }}>
                      {tr('Chat')}
                    </Text>
                  </View>
                  <View
                    role="button"
                    accessibilityLabel={tr('Room')}
                    onPress={() => changeMode(1)}
                    style={{
                      flex: 1,
                      minHeight: spacing.rowMinHeight,
                      borderRadius: 8,
                      backgroundColor: modeIndex() === 1 ? token('surface') : 'transparent',
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Text style={{ ...type.subheadlineMedium, color: token('foreground') }}>
                      {tr('Room')}
                    </Text>
                  </View>
                </View>
              }
            >
              <SegmentedControl
                items={[{ title: tr('Chat') }, { title: tr('Room') }]}
                selectedIndex={modeIndex()}
                onChange={({ index }) => changeMode(index)}
                style={{ minHeight: spacing.rowMinHeight }}
              />
            </If>
          </View>
        </If>

        <If when={props.directTask}>
          {titleField()}
          <InsetGroup elevated header={tr('Target computer')}>
            <GroupRow
              leading={
                <StatusDot kind={eligible(targetRootId()) ? 'online' : 'offline'} size={8} />
              }
              title={selectedHostName()}
            />
          </InsetGroup>
        </If>
        <If when={savedHosts().length > 1 && !props.directTask}>
          <InsetGroup elevated header={tr('Target computer')}>
            <MenuButton
              accessibilityLabel={tr('Target computer')}
              title={tr('Target computer')}
              items={hostMenuItems()}
              disabled={creating() || !!createdRoom()}
              onSelect={({ id }) => {
                if (!eligible(id)) return;
                changeRoot(id);
              }}
            >
              <GroupRow
                leading={
                  <StatusDot kind={eligible(targetRootId()) ? 'online' : 'offline'} size={8} />
                }
                title={selectedHostName()}
                chevron
              />
            </MenuButton>
          </InsetGroup>
        </If>

        <InsetGroup elevated header={tr('Workspace')}>
          <If
            when={workspaces().length > 0}
            else={
              <GroupRow
                multiline
                title={
                  !eligible(targetRootId())
                    ? tr('Offline')
                    : loadingWorkspaces()
                      ? tr('Loading workspaces…')
                      : tr('Unavailable')
                }
                subtitle={
                  ready() && !submission()
                    ? tr('Add a project on this computer to get started.')
                    : undefined
                }
              />
            }
          >
            <MenuButton
              accessibilityLabel={tr('Workspace')}
              disabled={
                loadingWorkspaces() || workspaces().length < 2 || creating() || !!createdRoom()
              }
              items={workspaces().map(({ id, label, subtitle }) => ({
                id,
                label,
                subtitle,
                checked: id === selectedWorkspaceId(),
                singleSelection: true,
              }))}
              onSelect={({ id }) => changeWorkspace(id)}
            >
              <GroupRow
                leading={<Icon name="folder" color={token('primary')} size={18} />}
                title={selectedWorkspace()?.label ?? ''}
                subtitle={selectedWorkspace()?.subtitle}
                chevron={workspaces().length > 1}
              />
            </MenuButton>
          </If>
        </InsetGroup>

        <If when={modeIndex() === 0 && (!props.directTask || loadingRoles() || hasRoleChoice())}>
          <InsetGroup elevated>
            <GroupRow
              title={tr('Advanced options')}
              multiline
              value={
                !advanced() && !loadingRoles() && selectedRoleSlug()
                  ? (selectedRole()?.name ?? tr('Unavailable'))
                  : undefined
              }
              subtitle={!props.directTask && !advanced() ? title().trim() || undefined : undefined}
              disabled={creating()}
              trailing={
                <Icon
                  name={advanced() ? 'chevronDown' : 'chevronRight'}
                  size={16}
                  color={token('tertiary-foreground')}
                />
              }
              onPress={() => advanced.update((open) => !open)}
              divider={advanced() && (loadingRoles() || hasRoleChoice())}
            />
            <If when={advanced() && loadingRoles()}>
              <GroupRow title={tr('Loading…')} />
            </If>
            <If when={advanced() && hasRoleChoice()}>
              <SettingChoice
                title={tr('Role')}
                value={selectedRoleSlug()}
                disabled={loadingWorkspaces() || loadingRoles() || creating()}
                options={[
                  { id: '', label: tr('None') },
                  ...roles().map((role) => ({
                    id: role.slug,
                    label: [
                      role.name,
                      role.backendDisplay
                        ? [role.backendDisplay.label, role.backendDisplay.hostName]
                            .filter(Boolean)
                            .join(' · ')
                        : null,
                      role.permissions === 'read_only'
                        ? tr('Read-only')
                        : role.permissions === 'workspace_write'
                          ? tr('Workspace write')
                          : null,
                      role.workspace === 'worktree' ? tr('Worktree') : null,
                    ]
                      .filter(Boolean)
                      .join(' · '),
                  })),
                ]}
                change={changeRole}
              />
            </If>
          </InsetGroup>
        </If>

        <If when={!props.directTask && (modeIndex() === 1 || advanced())}>{titleField()}</If>
        <If when={modeIndex() === 1}>
          <SearchField
            placeholder={tr('Search chats')}
            value={invite.query()}
            onChange={invite.query.set}
          />
          <If when={invite.error()}>
            <BannerNotice title={String(invite.error())} tone="destructive" />
          </If>
          <InsetGroup elevated header={tr('Room members')}>
            <If when={loadingRoles()}>
              <GroupRow title={tr('Loading…')} />
            </If>
            <If when={!loadingRoles() && !candidates().length}>
              <GroupRow title={tr('No agents available')} />
            </If>
            <Each of={candidates()} key={(item) => item.id}>
              {(item, index) => (
                <GroupRow
                  variant="glass"
                  selected={memberIds().includes(item().id)}
                  title={item().title}
                  subtitle={item().subtitle}
                  multiline
                  divider={index() < candidates().length - 1}
                  disabled={creating() || !!createdRoom()}
                  trailing={
                    memberIds().includes(item().id) ? (
                      <Icon name="check" size={16} color={token('primary')} />
                    ) : undefined
                  }
                  onPress={() =>
                    changeMembers(
                      memberIds().includes(item().id)
                        ? memberIds().filter((id) => id !== item().id)
                        : [...memberIds(), item().id],
                    )
                  }
                />
              )}
            </Each>
          </InsetGroup>
        </If>

        <View style={{ paddingHorizontal: spacing.pageX, gap: 8 }}>
          <If
            when={
              props.directTask &&
              hostBakaWorkItems(props.directTask.rootId)?.sessionId !== props.directTask.sessionId
            }
          >
            <BannerNotice tone="destructive" title={tr('Unavailable')} />
          </If>
          <If when={error()}>
            {(message) => <BannerNotice tone="destructive" title={message()} />}
          </If>
          <If when={createdRoom() && !creating()}>
            <ActionButton
              variant="glassQuiet"
              title={tr('Retry')}
              disabled={!canCreate()}
              onPress={() => void handleCreate()}
            />
          </If>
        </View>
      </Scroll>
    </ConversationSheet>
  );
}
