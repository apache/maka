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

import { cleanup, effect, Scroll, signal, Text, untracked, View } from 'nsh';
import type {
  AgentCreated,
  AgentSession,
  AgentWorkspaceSelection,
} from '../../../../packages/plugin-sdk/src/index.js';
import { HostProvider, searchSessions, useHost, type Host, type Output } from './host';
import { Icon } from './Icon';
import { tr } from './locale';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { RoleSelect } from './RoleSelect';
import type { RoleSummary } from './roleSettingsState';
import { roomInviteNavigation } from './roomInviteNavigation';
import {
  defaultJoinRootId,
  isJoinHostAvailable,
  joinHostStatusKey,
  reconcileJoinRootId,
  shouldShowJoinHostPicker,
} from './roomJoinState';
import { roomResult, workspaceTailName } from './roomMessage';
import type { RootInfo } from './scopedRoots';
import {
  ActionButton,
  bodyTextStyle,
  Button,
  C,
  captionTextStyle,
  inputBorderRadius,
  inputTextStyle,
  lineWidth,
  radius,
  stateLayer,
} from './ui';
import { Input } from './Workbench';
import { canUseNativeFolderPicker, chooseNativeFolder } from './nativeFolderPicker';
import { errorText, renderText } from './text';
import { WorkspacePicker } from './WorkspacePicker';

type Props = {
  roots(): readonly RootInfo[];
  activeRootId(): string;
  localRootId: string;
  initialWorkspace(rootId: string): string | undefined;
  resolveHost(rootId: string): Promise<Host>;
  open(rootId: string, id: string): Promise<boolean>;
};
type Choice = 'human' | 'bot' | 'existing' | 'new';
type Preview = Output<'agent', 'previewRoomInvite'>;
const field = () => ({
  ...inputTextStyle,
  color: C.text,
  backgroundColor: C.raised,
  borderWidth: lineWidth(),
  borderColor: C.line,
  borderRadius: inputBorderRadius(),
  padding: 10,
});
const row = { flexDirection: 'row', alignItems: 'center', gap: 10 } as const;

export function RoomJoin(props: Props) {
  const links = () => {
    const request = roomInviteNavigation();
    return request?.kind === 'join' ? [request.uri] : [];
  };
  return (
    <Each of={links()} key={(uri) => uri}>
      {(uri) => <JoinDialog {...props} uri={uri()} />}
    </Each>
  );
}

function JoinDialog(props: Props & { uri: string }) {
  const initialRootId = defaultJoinRootId(props.roots(), props.activeRootId(), props.localRootId);
  const selectedRootId = signal(initialRootId);
  const selectedRoot = () => props.roots().find((root) => root.rootId === selectedRootId());
  const resolved = signal<{ rootId: string; host: Host } | null>(null);
  const activeHost = () => {
    const current = resolved();
    return current?.rootId === selectedRootId() ? current.host : null;
  };
  const uri = signal(props.uri);
  const preview = signal<Preview | null>(null);
  const bot = signal<string | null>(null);
  const botTitle = signal<string | null>(null);
  const phase = signal<'idle' | 'previewing' | 'joining'>('idle');
  const pickingFolder = signal(false);
  const joining = () => phase() === 'joining';
  const busy = () => phase() !== 'idle' || pickingFolder();
  const error = signal('');
  const name = signal<string | null>(null);
  const defaultName = () => selectedRoot()?.name ?? '';
  const displayName = () => (name() ?? defaultName()).trim();
  const agentName = signal('');
  const choice = signal<Choice>('human');
  const existing = signal<AgentSession | null>(null);
  const role = signal<RoleSummary | null>(null);
  const defaultAgentName = () => {
    switch (choice()) {
      case 'bot':
        return botTitle()?.trim() || 'Baka';
      case 'existing':
        return existing()?.title ?? '';
      case 'new':
        return role()?.name ?? preview()?.title ?? '';
      default:
        return '';
    }
  };
  const initialPath = props.initialWorkspace(initialRootId);
  const workspace = signal<AgentWorkspaceSelection | null>(
    initialPath ? { kind: 'directory', path: initialPath } : null,
  );
  const picking = signal(false);
  const created = signal<string | null>(null);
  let alive = true;
  let hostResolveSeq = 0;
  let submitSeq = 0;
  let autoPreview = Boolean(props.uri);
  cleanup(() => {
    alive = false;
  });
  const close = () => roomInviteNavigation.set(null);
  const open = async (rootId: string, sessionId: string) => {
    if (alive && (await props.open(rootId, sessionId)) && alive) close();
  };
  const submit = async () => {
    const host = activeHost();
    const rootId = selectedRootId();
    if (busy() || !host) return;
    const seq = ++submitSeq;
    const room = preview();
    phase.set(room ? 'joining' : 'previewing');
    error.set('');
    try {
      if (!room) {
        const result = await host.query('agent', 'previewRoomInvite', { uri: uri().trim() });
        if (!alive || seq !== submitSeq) return;
        if (result.sessionId) {
          if (result.needsRouteRefresh) {
            phase.set('joining');
            const joined = roomResult<Output<'agent', 'joinRoom'>>(
              (
                await host.control('joinRoom', {
                  uri: uri().trim(),
                  name: displayName() || result.hostName || 'Guest',
                })
              ).reply,
            );
            if (!alive || seq !== submitSeq) return;
            await open(rootId, joined.sessionId);
          } else {
            await open(rootId, result.sessionId);
          }
        } else {
          if (result.mode === 'collaborate') {
            const head = await host.query('agent', 'botOutbox', { limit: 0 });
            if (!alive || seq !== submitSeq) return;
            bot.set(head.sessionId ?? null);
            let resolvedBotTitle: string | null = null;
            if (head.sessionId) {
              try {
                const observed = await host.query('agent', 'observe', {
                  sessionId: head.sessionId,
                });
                if (!alive || seq !== submitSeq) return;
                resolvedBotTitle = observed.session.title || null;
              } catch {
                resolvedBotTitle = null;
              }
            }
            botTitle.set(resolvedBotTitle);
          }
          preview.set(result);
        }
        return;
      }
      let sessionId: string | undefined;
      switch (choice()) {
        case 'bot':
          sessionId = bot()!;
          break;
        case 'existing':
          sessionId = existing()!.id;
          break;
        case 'new': {
          if (!created()) {
            const selected = role();
            const result = roomResult<AgentCreated>(
              (
                await host.control('create', {
                  kind: 'agent',
                  title: selected?.name ?? room.title,
                  labels: [],
                  role: selected?.slug,
                  roleLocation: selected?.location,
                  workspace: workspace()!,
                })
              ).reply,
            );
            if (!alive || seq !== submitSeq) return;
            if (result.kind !== 'created') throw new Error(result.reason ?? result.kind);
            created.set(result.session.id);
          }
          sessionId = created()!;
          break;
        }
      }
      const customAgentName = choice() !== 'human' ? agentName().trim() : '';
      const joined = roomResult<Output<'agent', 'joinRoom'>>(
        (
          await host.control('joinRoom', {
            uri: uri().trim(),
            name: displayName(),
            sessionId,
            ...(customAgentName ? { agentDisplayName: customAgentName } : {}),
          })
        ).reply,
      );
      if (!alive || seq !== submitSeq) return;
      await open(rootId, joined.sessionId);
    } catch (reason) {
      if (alive && seq === submitSeq) {
        error.set(reason instanceof Error ? reason.message : String(reason));
      }
    } finally {
      if (alive && seq === submitSeq) phase.set('idle');
    }
  };
  const resetForHost = (nextRootId: string, preservePreview: boolean) => {
    submitSeq += 1;
    phase.set('idle');
    preview.set(null);
    bot.set(null);
    botTitle.set(null);
    existing.set(null);
    role.set(null);
    created.set(null);
    choice.set('human');
    error.set('');
    picking.set(false);
    name.set(null);
    agentName.set('');
    const nextPath = props.initialWorkspace(nextRootId);
    workspace.set(nextPath ? { kind: 'directory', path: nextPath } : null);
    autoPreview = preservePreview && Boolean(uri().trim());
    selectedRootId.set(nextRootId);
  };
  effect(() => {
    const roots = props.roots();
    const current = untracked(selectedRootId);
    const next = reconcileJoinRootId(roots, current, props.localRootId);
    if (next !== current) {
      untracked(() => resetForHost(next, Boolean(preview()) || autoPreview));
    }
  });
  effect(() => {
    const rootId = selectedRootId();
    const root = selectedRoot();
    const available = Boolean(root && isJoinHostAvailable(root));
    const seq = ++hostResolveSeq;
    if (!available) {
      resolved.set(null);
      picking.set(false);
      return;
    }
    void props.resolveHost(rootId).then(
      (host) => {
        if (!alive || seq !== hostResolveSeq) return;
        resolved.set({ rootId, host });
        error.set('');
        if (autoPreview && uri().trim()) {
          autoPreview = false;
          void submit();
        }
      },
      (reason) => {
        if (!alive || seq !== hostResolveSeq) return;
        resolved.set(null);
        error.set(reason instanceof Error ? reason.message : String(reason));
      },
    );
  });
  const selectHost = (root: RootInfo) => {
    if (
      joining() ||
      pickingFolder() ||
      root.rootId === selectedRootId() ||
      !isJoinHostAvailable(root)
    )
      return;
    resetForHost(root.rootId, Boolean(preview()) || phase() === 'previewing');
  };
  const openWorkspacePicker = async () => {
    if (!alive || busy() || !!created()) return;
    const host = activeHost();
    if (!host) return;
    const root = selectedRoot();
    const target = root ? { hostFs: root.hostFs, wslDistro: root.wslDistro } : host;
    if (!canUseNativeFolderPicker(target)) {
      picking.set(true);
      return;
    }
    const rootId = selectedRootId();
    const seq = hostResolveSeq;
    pickingFolder.set(true);
    error.set('');
    try {
      const path = await chooseNativeFolder(target.wslDistro);
      if (!path || !alive || selectedRootId() !== rootId || seq !== hostResolveSeq || created())
        return;
      workspace.set({ kind: 'directory', path });
      role.set(null);
    } catch (reason) {
      if (alive && selectedRootId() === rootId && seq === hostResolveSeq) {
        error.set(
          renderText(
            errorText(
              reason,
              'This folder is unavailable or cannot be opened. Choose another location or retry.',
            ),
          ),
        );
      }
    } finally {
      if (alive) pickingFolder.set(false);
    }
  };
  const canSubmit = () =>
    !busy() &&
    Boolean(activeHost()) &&
    Boolean(selectedRoot() && isJoinHostAvailable(selectedRoot()!)) &&
    (preview()
      ? Boolean(displayName()) &&
        (choice() !== 'existing' || !!existing()) &&
        (choice() !== 'bot' || !!bot()) &&
        (choice() !== 'new' || !!workspace())
      : !!uri().trim());
  const option = (
    value: Choice,
    icon: 'baka' | 'user' | 'conversation' | 'plus',
    label: string,
  ) => {
    const selected = () => choice() === value;
    return (
      <Button
        accessibilityLabel={label}
        selected={selected()}
        disabled={busy()}
        onPress={() => {
          if (choice() !== value) {
            agentName.set('');
            choice.set(value);
          }
        }}
        style={{
          ...row,
          borderRadius: radius(10),
          padding: 10,
          backgroundColor: selected() ? stateLayer('selected') : 'transparent',
        }}
        hoverStyle={{ backgroundColor: stateLayer('hover') }}
        activeStyle={{ backgroundColor: stateLayer('press') }}
      >
        <Icon name={icon} size={17} color={selected() ? C.accentText : C.secondary} />
        <Text style={{ ...bodyTextStyle, color: C.text, flex: 1 }}>{label}</Text>
        <If when={selected()}>
          <Icon name="check" size={16} color={C.accentText} />
        </If>
      </Button>
    );
  };
  const folder = () => {
    const ws = workspace();
    return ws && 'path' in ws ? workspaceTailName(ws.path) : tr('Choose workspace');
  };
  return (
    <>
      <ModalDialog
        size="form"
        onCancel={() => {
          if (!joining() && !pickingFolder()) close();
        }}
      >
        <DialogHeader
          icon={<Icon name="rooms" size={20} color={C.accentText} />}
          title={
            preview()
              ? tr('{room} · from {host}', { room: preview()!.title, host: preview()!.hostName })
              : tr('Join room')
          }
          detail={preview() ? tr('Only this room is shared.') : undefined}
        />
        <Scroll style={{ minHeight: 0, flexShrink: 1 }} contentStyle={{ gap: 8 }}>
          <If when={shouldShowJoinHostPicker(props.roots())}>
            <View style={{ gap: 4 }}>
              <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('Join from')}</Text>
              <View style={{ gap: 2 }}>
                <Each of={props.roots()} key={(root) => root.rootId}>
                  {(root) => {
                    const selected = () => selectedRootId() === root().rootId;
                    const available = () => isJoinHostAvailable(root());
                    const statusKey = () => joinHostStatusKey(root());
                    return (
                      <Button
                        accessibilityLabel={root().name}
                        selected={selected()}
                        disabled={joining() || !available()}
                        onPress={() => selectHost(root())}
                        style={{
                          ...row,
                          borderRadius: radius(10),
                          padding: 10,
                          opacity: available() ? 1 : 0.55,
                          backgroundColor: selected() ? stateLayer('selected') : 'transparent',
                        }}
                        hoverStyle={{ backgroundColor: stateLayer('hover') }}
                        activeStyle={{ backgroundColor: stateLayer('press') }}
                      >
                        <View
                          style={{
                            width: 8,
                            height: 8,
                            borderRadius: 4,
                            backgroundColor: available() ? C.success : C.muted,
                          }}
                        />
                        <Text style={{ ...bodyTextStyle, color: C.text, flex: 1 }}>
                          {root().name}
                        </Text>
                        <If when={statusKey()}>
                          <Text style={{ ...captionTextStyle, color: C.muted }}>
                            {tr(statusKey()!)}
                          </Text>
                        </If>
                        <If when={selected()}>
                          <Icon name="check" size={16} color={C.accentText} />
                        </If>
                      </Button>
                    );
                  }}
                </Each>
              </View>
            </View>
          </If>
          <If
            when={preview()}
            else={
              <Input
                accessibilityLabel={tr('Invite link')}
                placeholder={tr('Paste invitation link')}
                value={uri()}
                onChange={({ value }) => {
                  uri.set(value);
                  error.set('');
                }}
                onSubmit={() => {
                  if (canSubmit()) void submit();
                }}
                readonly={busy()}
                style={field()}
                focusStyle={{ borderColor: C.accent }}
              />
            }
          >
            <View style={{ gap: 4 }}>
              <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('Display name')}</Text>
              <Input
                accessibilityLabel={tr('Display name')}
                placeholder={tr('Display name')}
                readonly={busy()}
                value={name() ?? defaultName()}
                onChange={({ value }) => name.set(value)}
                style={field()}
                focusStyle={{ borderColor: C.accent }}
              />
            </View>
            <If
              when={preview()?.mode === 'collaborate'}
              else={
                <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('Chat only')}</Text>
              }
            >
              <If when={activeHost()}>
                <HostProvider value={activeHost()!}>
                  <View style={{ gap: 2 }}>
                    <If when={bot()}>
                      {option('bot', 'baka', tr('Local Baka'))}
                      <If when={choice() === 'bot'}>
                        <Text
                          style={{
                            ...captionTextStyle,
                            color: C.secondary,
                            paddingHorizontal: 10,
                            paddingBottom: 6,
                          }}
                        >
                          {tr(
                            'Members can wake your Baka with its current conversation and tools.',
                          )}
                        </Text>
                      </If>
                    </If>
                    {option('human', 'user', tr('Just me'))}
                    {option(
                      'existing',
                      'conversation',
                      existing()?.title || tr('Existing conversation'),
                    )}
                    <If when={choice() === 'existing'}>
                      <SessionSearch bot={bot} select={existing.set} selected={existing} />
                    </If>
                    {option('new', 'plus', tr('New conversation'))}
                    <If when={choice() === 'new'}>
                      <View style={{ ...row, paddingHorizontal: 10 }}>
                        <ActionButton
                          label={folder()}
                          icon="folder"
                          disabled={busy() || !!created()}
                          onPress={() => void openWorkspacePicker()}
                        />
                        <RoleSelect
                          workspace={workspace}
                          selected={role}
                          disabled={() => busy() || !!created()}
                          select={role.set}
                          clear={() => role.set(null)}
                        />
                      </View>
                    </If>
                  </View>
                  <If when={choice() !== 'human'}>
                    <View style={{ gap: 4, paddingTop: 4 }}>
                      <Text style={{ ...captionTextStyle, color: C.secondary }}>
                        {tr('Agent display name')}
                      </Text>
                      <Input
                        accessibilityLabel={tr('Agent display name')}
                        placeholder={defaultAgentName()}
                        readonly={busy()}
                        value={agentName()}
                        onChange={({ value }) => agentName.set(value)}
                        style={field()}
                        focusStyle={{ borderColor: C.accent }}
                      />
                    </View>
                  </If>
                </HostProvider>
              </If>
            </If>
          </If>
          <If when={error()}>
            <Text style={{ ...captionTextStyle, color: C.danger }}>{error()}</Text>
          </If>
        </Scroll>
        <DialogFooter>
          <ActionButton
            tone="quiet"
            label={tr('Cancel')}
            disabled={joining() || pickingFolder()}
            onPress={close}
          />
          <ActionButton
            tone="primary"
            label={preview() ? tr('Join room') : tr('Preview')}
            disabled={!canSubmit()}
            onPress={() => void submit()}
          />
        </DialogFooter>
      </ModalDialog>
      <If when={picking() && activeHost()}>
        <HostProvider value={activeHost()!}>
          <WorkspacePicker
            instance={1}
            current={picking}
            target={
              selectedRoot()
                ? {
                    name: selectedRoot()!.name,
                    hostFs: selectedRoot()!.hostFs,
                    wslDistro: selectedRoot()!.wslDistro,
                    query: activeHost()!.query,
                  }
                : undefined
            }
            close={() => {
              picking.set(false);
              return true;
            }}
            create={(ws) => {
              workspace.set(ws);
              role.set(null);
              picking.set(false);
            }}
          />
        </HostProvider>
      </If>
    </>
  );
}

function SessionSearch(props: {
  bot(): string | null;
  selected(): AgentSession | null;
  select(session: AgentSession): void;
}) {
  const host = useHost();
  const query = signal('');
  const sessions = signal<AgentSession[]>([]);
  const error = signal('');
  effect(() => {
    let current = true;
    cleanup(() => {
      current = false;
    });
    error.set('');
    sessions.set([]);
    void searchSessions(host, 'agent', query()).then(
      (list) => {
        if (current)
          sessions.set(list.filter((s) => !s.archived && !s.incognito && s.id !== props.bot()));
      },
      (reason) => {
        if (current) error.set(String(reason));
      },
    );
  });
  return (
    <View style={{ paddingHorizontal: 10, gap: 4 }}>
      <Input
        accessibilityLabel={tr('Search sessions…')}
        placeholder={tr('Search sessions…')}
        value={query()}
        onChange={({ value }) => query.set(value)}
        style={field()}
        focusStyle={{ borderColor: C.accent }}
      />
      <If when={error()}>
        <Text style={{ ...captionTextStyle, color: C.danger }}>{error()}</Text>
      </If>
      <Each of={sessions()} key={(session) => session.id}>
        {(session) => {
          const selected = () => props.selected()?.id === session().id;
          return (
            <Button
              accessibilityLabel={session().title}
              selected={selected()}
              onPress={() => props.select(session())}
              style={{
                ...row,
                borderRadius: radius(8),
                paddingHorizontal: 10,
                paddingVertical: 7,
                backgroundColor: selected() ? stateLayer('selected') : 'transparent',
              }}
              hoverStyle={{ backgroundColor: stateLayer('hover') }}
              activeStyle={{ backgroundColor: stateLayer('press') }}
            >
              <Text style={{ ...bodyTextStyle, color: C.text, flex: 1, numberOfLines: 1 }}>
                {session().title}
              </Text>
              <If when={selected()}>
                <Icon name="check" size={14} color={C.accentText} />
              </If>
            </Button>
          );
        }}
      </Each>
    </View>
  );
}
