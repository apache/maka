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
  effect,
  platform,
  untracked,
  Scroll,
  signal,
  Text,
  View,
  token,
  type Signal,
} from 'nsh';
import { Input, MenuButton, Sheet, type MenuButtonItem } from 'nsh/base';
import { SegmentedControl } from 'nsh-system-controls';
import {
  hasAgentEndpoint,
  hostMutate,
  MutationRejected,
  type AgentModelChoice,
  type AgentWorkspaceSelection,
} from '../../bridge';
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
  hostSessions,
  listHostDirectoryRoots,
  listHostProjects,
  listHostModels,
  type ScopedSession,
} from '../../state/sessions';
import type { ServiceMethods } from '../../../../../../packages/plugin-sdk/src/generated/methods';
import {
  loadModelCatalog,
  labelModelChoices,
  modelBackend,
  modelConnectionLabels,
  modelLabel,
  resolveDefaultModel,
} from '../../state/settings/models';
import { settingsRpc } from '../../state/settings/rpc';
import { SettingChoice } from '../settings/SettingsForm';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, BannerNotice, GroupRow, Icon, InsetGroup, StatusDot } from '../../ui';
import { confirmDiscard, SheetHeader, sheetInsets } from '../../ui/SheetHeader';

interface WorkspaceOption {
  id: string;
  label: string;
  subtitle: string;
  selection: AgentWorkspaceSelection;
}

type CreateInput = Omit<Parameters<typeof createHostSession>[0], 'generation' | 'operationId'>;

let lastUsedRootId: string | undefined;

export function NewChatSheet(props: {
  open: boolean;
  onClose: () => void;
  onCreated: (session: ScopedSession) => void;
}) {
  const layout = sheetInsets();
  const targetRootId = signal('');
  let initialRootId = '';
  const modeIndex = signal(0);
  const title = signal('');
  const workspaces = signal<WorkspaceOption[]>([]);
  const selectedWorkspaceId = signal('');
  const models = signal<AgentModelChoice[]>([]);
  const defaultModel = signal<Awaited<ReturnType<typeof resolveDefaultModel>>>(null);
  const modelIndex = signal('');
  const presets = signal<ServiceMethods['agent']['presets']['output']>([]);
  const memberIds = signal<string[]>([]);
  const createdRoom = signal<ScopedSession | null>(null);
  const submission = signal<{ input: CreateInput; operationId: string } | null>(null);
  const readyGeneration = signal<number | null>(null);
  const ready = () =>
    readyGeneration() !== null && readyGeneration() === activeHostInfo(targetRootId())?.generation;
  const loadingWorkspaces = signal(false);
  const loadingPresets = signal(false);
  const creating = signal(false);
  const error = signal<string | null>(null);
  const eligibleHosts = () =>
    connectedHosts().filter(({ connection }) => hasAgentEndpoint(connection));
  const eligible = (id: string) => eligibleHosts().some(({ host }) => host.rootId === id);
  function edit<T>(field: Signal<T>) {
    return (value: T) => {
      if (creating() || createdRoom() || field() === value) return;
      submission.set(null);
      field.set(value);
    };
  }
  const changeRoot = edit(targetRootId);
  const changeMode = edit(modeIndex);
  const changeWorkspace = edit(selectedWorkspaceId);
  const changeModel = edit(modelIndex);
  const changeMembers = edit(memberIds);
  const changeTitle = edit(title);

  effect(() => {
    if (!props.open) return;
    const scope = untracked(selectedScopeRootId);
    const hosts = untracked(eligibleHosts);
    const preferred =
      hosts.find(({ host }) => host.rootId === scope) ??
      hosts.find(({ host }) => host.rootId === lastUsedRootId) ??
      hosts[0];
    initialRootId = preferred?.host.rootId ?? '';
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
    workspaces.set([]);
    selectedWorkspaceId.set('');
    models.set([]);
    defaultModel.set(null);
    modelIndex.set('');
    loadingWorkspaces.set(true);
    readyGeneration.set(null);
    const current = () => !cancelled && generation === activeHostInfo(rootId)?.generation;
    const rpc = settingsRpc(rootId);
    const settings = activeHostInfo(rootId)?.endpoints.includes('settings');
    void Promise.all([
      listHostProjects(rootId, current),
      listHostDirectoryRoots(rootId),
      listHostModels(rootId, current),
      settings ? loadModelCatalog(rpc) : null,
    ])
      .then(async ([projects, roots, choices, catalog]) => {
        if (!current()) return;
        const model = await resolveDefaultModel(rpc, catalog?.defaultTarget ?? null).catch(
          (cause) => {
            console.warn('Default model unavailable', cause);
            return null;
          },
        );
        if (!current()) return;
        const opts: WorkspaceOption[] = projects.map((project) => ({
          id: 'proj:' + project.reference.id,
          label: project.name,
          subtitle: project.path,
          selection: { kind: 'project', projectId: project.reference.id, path: project.path },
        }));
        const paths = new Set(opts.map((option) => option.subtitle));
        for (const root of roots) {
          if (!paths.has(root.path))
            opts.push({
              id: 'dir:' + root.path,
              label: root.name,
              subtitle: root.path,
              selection: { kind: 'directory', path: root.path },
            });
        }
        workspaces.set(opts);
        selectedWorkspaceId.set(opts[0]?.id ?? '');
        const labels = modelConnectionLabels(catalog);
        models.set(labelModelChoices(choices, labels));
        defaultModel.set(
          model && {
            ...model,
            label: modelLabel(model.label, model.selection.connectionId, labels),
          },
        );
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
    presets.set([]);
    memberIds.set([]);
    loadingPresets.set(false);
    if (!props.open || !rootId || modeIndex() !== 1) return;
    let cancelled = false;
    cleanup(() => {
      cancelled = true;
    });
    loadingPresets.set(true);
    void settingsRpc(rootId)
      .query('agent', 'presets', {})
      .then((rows) => {
        if (!cancelled) presets.set(rows.filter((row) => row.availability.kind === 'available'));
      })
      .catch((cause) => {
        if (!cancelled) error.set(cause instanceof Error ? cause.message : String(cause));
      })
      .finally(() => {
        if (!cancelled) loadingPresets.set(false);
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
  const candidates = () => [
    ...presets().map((preset) => ({ id: 'preset:' + preset.id, title: preset.name })),
    ...hostSessions(targetRootId())
      .filter(({ session }) => session.kind === 'agent' && !session.archived)
      .map(({ session }) => ({ id: 'session:' + session.id, title: session.title })),
  ];
  const reset = () => {
    submission.set(null);
    targetRootId.set('');
    createdRoom.set(null);
    title.set('');
    modeIndex.set(0);
    readyGeneration.set(null);
    error.set(null);
    props.onClose();
  };
  const dirty = () =>
    targetRootId() !== initialRootId ||
    !!title().trim() ||
    modeIndex() !== 0 ||
    modelIndex() !== '' ||
    (!!selectedWorkspaceId() && selectedWorkspaceId() !== workspaces()[0]?.id);
  const canDismiss = () => !creating() && !createdRoom() && !dirty();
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
    hapticNotification('success');
    reset();
    props.onCreated(created);
  };

  const selectedBackend = () => {
    if (modelIndex() !== '') return models()[Number(modelIndex())]?.selection ?? null;
    const choice = defaultModel();
    return choice ? modelBackend(choice) : null;
  };

  const createInput = (): CreateInput | null => {
    const isRoom = modeIndex() === 1;
    const backend = isRoom ? null : selectedBackend();
    const picked = workspaces().find((w) => w.id === selectedWorkspaceId());
    if (!picked || (!isRoom && !backend)) return null;
    const cleanTitle = title().trim();
    return {
      rootId: targetRootId(),
      kind: isRoom ? 'room' : 'agent',
      title: cleanTitle || (isRoom ? tr('New Room') : tr('New Chat')),
      automaticTitle: !isRoom && !cleanTitle,
      workspace: picked.selection,
      backend,
    };
  };
  const canCreate = () =>
    !creating() &&
    eligible(targetRootId()) &&
    !loadingWorkspaces() &&
    !loadingPresets() &&
    ready() &&
    (submission() !== null || createInput() !== null);

  const handleCreate = async () => {
    if (!canCreate()) return;
    const generation = readyGeneration()!;
    // The journal matches the original input even if the Host's choices reload.
    const attempt = submission() ?? { input: createInput()!, operationId: crypto.randomUUID() };
    submission.set(attempt);
    const { rootId, workspace, kind } = attempt.input;
    const members = memberIds();
    const selectedPresets = presets();
    creating.set(true);
    error.set(null);
    try {
      const created = await createHostSession({
        ...attempt.input,
        generation,
        operationId: attempt.operationId,
      });
      submission.set(null);
      if (kind === 'room' && members.length) {
        createdRoom.set(created);
        const sessionIds: string[] = [];
        for (const id of members) {
          if (id.startsWith('session:')) sessionIds.push(id.slice(8));
          else {
            const preset = selectedPresets.find((row) => row.id === id.slice(7))!;
            const member = await createHostSession({
              rootId,
              generation,
              kind: 'agent',
              title: preset.name,
              automaticTitle: false,
              workspace,
              presetId: preset.id,
            });
            sessionIds.push(member.session.id);
          }
        }
        await hostMutate(
          'agent',
          'roomManage',
          {
            sessionId: created.session.id,
            action: { kind: 'add_members', memberSessionIds: sessionIds },
          },
          { rootId, generation },
        );
      }
      finish(created);
    } catch (cause) {
      if (cause instanceof MutationRejected) submission.set(null);
      hapticNotification('error');
      error.set(cause instanceof Error ? cause.message : String(cause));
    } finally {
      creating.set(false);
    }
  };

  return (
    <Sheet
      open={props.open}
      accessibilityLabel={tr('New Chat')}
      detents={['large']}
      closeOnSwipe={canDismiss()}
      closeOnEscape={canDismiss()}
      closeOnBackdropPress={canDismiss()}
      onCancel={() => {
        if (props.open && dirty()) void close();
      }}
      onOpenChange={({ open }) => {
        if (!open && canDismiss()) reset();
      }}
      backdropStyle={{ backgroundColor: token('scrim') }}
      popupStyle={{
        ...layout.extraGutters(),
        ...layout.keyboardBounds(),
        backgroundColor: token('grouped-bg'),
        borderTopLeftRadius: 20,
        borderTopRightRadius: 20,
        borderCurve: 'continuous',
        paddingTop: 4,
      }}
    >
      <SheetHeader
        title={modeIndex() === 1 ? tr('New Room') : tr('New Chat')}
        action={tr('Cancel')}
        onPress={() => void close()}
        disabled={creating()}
      />

      <Scroll
        testID="new-chat-form"
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{ paddingBottom: layout.bottomPadding() }}
        keyboardShouldPersistTaps="handled"
      >
        <If when={error()}>
          <BannerNotice tone="destructive" title={error()!} />
        </If>

        {/* Target Computer */}
        <If when={savedHosts().length > 1}>
          <InsetGroup elevated header={tr('Target computer')}>
            <MenuButton
              accessibilityLabel={tr('Target computer')}
              title={tr('Target computer')}
              items={hostMenuItems()}
              disabled={creating() || !!createdRoom()}
              onSelect={({ id }) => {
                if (!eligible(id)) return;
                hapticSelection();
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

        {/* Chat vs Room Segmented Control */}
        <View style={{ paddingHorizontal: spacing.pageX, marginBottom: 18 }}>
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
              onChange={({ index }) => {
                hapticSelection();
                changeMode(index);
              }}
              style={{ minHeight: spacing.rowMinHeight }}
            />
          </If>
        </View>

        {/* Workspace / Project Picker */}
        <InsetGroup elevated header={tr('Workspace')}>
          <If
            when={workspaces().length > 0}
            else={
              <GroupRow
                title={loadingWorkspaces() ? tr('Loading workspaces…') : tr('Default workspace')}
              />
            }
          >
            <Each of={workspaces()} key={(w) => w.id}>
              {(w, index) => (
                <GroupRow
                  leading={<Icon name="folder" color={token('primary')} size={18} />}
                  title={w().label}
                  subtitle={w().subtitle}
                  trailing={
                    selectedWorkspaceId() === w().id ? (
                      <Icon name="check" color={token('primary')} size={18} strokeWidth={2.4} />
                    ) : undefined
                  }
                  divider={index() < workspaces().length - 1}
                  disabled={creating() || !!createdRoom()}
                  onPress={() => {
                    hapticSelection();
                    changeWorkspace(w().id);
                  }}
                />
              )}
            </Each>
          </If>
        </InsetGroup>

        <If when={modeIndex() === 0}>
          <InsetGroup elevated>
            <SettingChoice
              title={tr('Model')}
              value={modelIndex()}
              disabled={loadingWorkspaces() || creating()}
              options={[
                { id: '', label: defaultModel()?.label ?? tr('Unavailable') },
                ...models().map((model, index) => ({ id: String(index), label: model.label })),
              ]}
              change={changeModel}
            />
          </InsetGroup>
        </If>

        <If when={modeIndex() === 1}>
          <InsetGroup elevated header={tr('Room members')}>
            <If when={loadingPresets()}>
              <GroupRow title={tr('Loading…')} />
            </If>
            <Each of={candidates()} key={(item) => item.id}>
              {(item, index) => (
                <GroupRow
                  title={item().title}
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

        {/* Optional Title */}
        <InsetGroup elevated header={tr('Title (optional)')}>
          <View style={{ paddingHorizontal: 16, paddingVertical: 10 }}>
            <Input
              accessibilityLabel={tr('Conversation title')}
              value={title()}
              placeholder={
                modeIndex() === 1 ? tr('Name this room') : tr('Leave blank for automatic title')
              }
              onChange={({ value }) => changeTitle(value)}
              style={{
                minHeight: spacing.rowMinHeight,
                ...type.body,
                color: token('foreground'),
                placeholderColor: token('muted-foreground'),
                backgroundColor: 'transparent',
              }}
            />
          </View>
        </InsetGroup>

        <View style={{ paddingHorizontal: spacing.pageX }}>
          <ActionButton
            variant="glassPrimary"
            minHeight={46}
            title={
              createdRoom()
                ? tr('Open Conversation')
                : savedHosts().length > 1 && !creating()
                  ? modeIndex() === 1
                    ? tr('Create Room on {name}', { name: selectedHostName() })
                    : tr('Start Chat on {name}', { name: selectedHostName() })
                  : creating()
                    ? tr('Creating…')
                    : modeIndex() === 1
                      ? tr('Create Room')
                      : tr('Start Chat')
            }
            disabled={creating() || (!createdRoom() && !canCreate())}
            onPress={() => {
              if (creating()) return;
              const room = createdRoom();
              if (room) finish(room);
              else void handleCreate();
            }}
          />
        </View>
      </Scroll>
    </Sheet>
  );
}
