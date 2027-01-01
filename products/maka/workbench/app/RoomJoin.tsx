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

import { cleanup, effect, platform, Scroll, signal, Text, untracked, View } from 'nsh';
import {
  Button,
  FONT_SIZES,
  resolveInputBorderRadius,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveSecondaryTextStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import type {
  AgentCreated,
  AgentSession,
  AgentWorkspaceSelection,
} from '../../../../packages/plugin-sdk/src/index.js';
import { HostProvider, searchRoomAgents, useHost, type Host, type Output } from './host';
import { Icon } from './Icon';
import { tr } from './locale';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { RoleSelect } from './RoleSelect';
import type { RoleSummary } from './roleSettingsState';
import { RoomHomeLabel, roomRoleAccess } from './RoomAgentLabels';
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

import { Input } from './Workbench';
import { WorkspacePicker } from './WorkspacePicker';

type Props = {
  roots(): readonly RootInfo[];
  activeRootId(): string;
  localRootId: string;
  initialWorkspace(rootId: string): string | undefined;
  resolveHost(rootId: string): Promise<Host>;
  open(rootId: string, id: string): Promise<boolean>;
};
type Choice = 'human' | 'baka' | 'existing' | 'new';
type Preview = Output<'agent', 'previewRoomInvite'>;
function useFieldStyle() {
  const theme = () => useResolvedTheme();
  const isTouch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
  return () => ({
    fontSize: isTouch() ? 16 : FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : isTouch() ? 22 : 20,
    color: theme().colors.text,
    backgroundColor: theme().colors.raised,
    borderWidth: theme().geometry.lineWidth,
    borderColor: theme().colors.line,
    borderRadius: resolveInputBorderRadius(theme()),
    padding: 10,
  });
}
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
  const theme = () => useResolvedTheme();
  const field = useFieldStyle();
  const bodyStyle = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const sheetTone = (role: 'secondary' | 'muted' | 'danger' | 'accentText') => {
    const t = theme();
    const bg = t.surfaces.sheet.background;
    return resolveReadableToneAcross(
      t.colors[role],
      [
        bg,
        resolveOpaqueLayer(t.states.hover, bg),
        resolveOpaqueLayer(t.states.press, bg),
        resolveOpaqueLayer(t.states.selected, bg),
      ],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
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
  const baka = signal<string | null>(null);
  const bakaTitle = signal<string | null>(null);
  const phase = signal<'idle' | 'previewing' | 'joining'>('idle');
  const joining = () => phase() === 'joining';
  const busy = () => phase() !== 'idle';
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
      case 'baka':
        return bakaTitle()?.trim() || 'Baka';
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
            const head = await host.query('agent', 'bakaOutbox', { limit: 0 });
            if (!alive || seq !== submitSeq) return;
            baka.set(head.sessionId ?? null);
            let resolvedBakaTitle: string | null = null;
            if (head.sessionId) {
              try {
                const meta = (
                  await host.query('agent', 'sessionMetadata', {
                    sessionIds: [head.sessionId],
                  })
                ).sessions[0];
                if (!alive || seq !== submitSeq) return;
                resolvedBakaTitle = meta?.title || null;
              } catch {
                resolvedBakaTitle = null;
              }
            }
            bakaTitle.set(resolvedBakaTitle);
          }
          preview.set(result);
        }
        return;
      }
      let sessionId: string | undefined;
      switch (choice()) {
        case 'baka':
          sessionId = baka()!;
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
                  guestAgent: true,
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
            ...(choice() === 'new' ? { newAgent: true } : {}),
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
    baka.set(null);
    bakaTitle.set(null);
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
    if (joining() || root.rootId === selectedRootId() || !isJoinHostAvailable(root)) return;
    resetForHost(root.rootId, Boolean(preview()) || phase() === 'previewing');
  };
  const canSubmit = () =>
    !busy() &&
    Boolean(activeHost()) &&
    Boolean(selectedRoot() && isJoinHostAvailable(selectedRoot()!)) &&
    (preview()
      ? Boolean(displayName()) &&
        (choice() !== 'existing' || !!existing()) &&
        (choice() !== 'baka' || !!baka()) &&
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
        emphasis="bare"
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
          justifyContent: 'flex-start',
          borderRadius: resolveThemeNominalRadius(theme(), 10),
          padding: 10,
          backgroundColor: selected() ? theme().states.selected : 'transparent',
        }}
        hoverStyle={{ backgroundColor: theme().states.hover }}
        activeStyle={{ backgroundColor: theme().states.press }}
      >
        <Icon
          name={icon}
          size={17}
          color={selected() ? sheetTone('accentText') : sheetTone('secondary')}
        />
        <Text style={{ ...bodyStyle(), color: theme().colors.text, flex: 1 }}>{label}</Text>
        <If when={selected()}>
          <Icon name="check" size={16} color={sheetTone('accentText')} />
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
          if (!joining()) close();
        }}
      >
        <DialogHeader
          icon={<Icon name="rooms" size={20} color={sheetTone('accentText')} />}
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
              <Text
                style={{
                  ...resolveSecondaryTextStyle(theme()),
                  color: sheetTone('secondary'),
                }}
              >
                {tr('Join from')}
              </Text>
              <View style={{ gap: 2 }}>
                <Each of={props.roots()} key={(root) => root.rootId}>
                  {(root) => {
                    const selected = () => selectedRootId() === root().rootId;
                    const available = () => isJoinHostAvailable(root());
                    const statusKey = () => joinHostStatusKey(root());
                    return (
                      <Button
                        emphasis="bare"
                        accessibilityLabel={root().name}
                        selected={selected()}
                        disabled={joining() || !available()}
                        onPress={() => selectHost(root())}
                        style={{
                          ...row,
                          justifyContent: 'flex-start',
                          borderRadius: resolveThemeNominalRadius(theme(), 10),
                          padding: 10,
                          opacity: available() ? 1 : 0.55,
                          backgroundColor: selected() ? theme().states.selected : 'transparent',
                        }}
                        hoverStyle={{ backgroundColor: theme().states.hover }}
                        activeStyle={{ backgroundColor: theme().states.press }}
                      >
                        <View
                          style={{
                            width: 8,
                            height: 8,
                            borderRadius: 4,
                            backgroundColor: available()
                              ? theme().colors.success
                              : theme().colors.muted,
                          }}
                        />
                        <Text style={{ ...bodyStyle(), color: theme().colors.text, flex: 1 }}>
                          {root().name}
                        </Text>
                        <If when={statusKey()}>
                          <Text
                            style={{
                              ...resolveSecondaryTextStyle(theme()),
                              color: sheetTone('muted'),
                            }}
                          >
                            {tr(statusKey()!)}
                          </Text>
                        </If>
                        <If when={selected()}>
                          <Icon name="check" size={16} color={sheetTone('accentText')} />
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
                focusStyle={{ borderColor: theme().colors.accent }}
              />
            }
          >
            <View style={{ gap: 4 }}>
              <Text
                style={{
                  ...resolveSecondaryTextStyle(theme()),
                  color: sheetTone('secondary'),
                }}
              >
                {tr('Display name')}
              </Text>
              <Input
                accessibilityLabel={tr('Display name')}
                placeholder={tr('Display name')}
                readonly={busy()}
                value={name() ?? defaultName()}
                onChange={({ value }) => name.set(value)}
                style={field()}
                focusStyle={{ borderColor: theme().colors.accent }}
              />
            </View>
            <If
              when={preview()?.mode === 'collaborate'}
              else={
                <Text
                  style={{
                    ...resolveSecondaryTextStyle(theme()),
                    color: sheetTone('secondary'),
                  }}
                >
                  {tr('Chat only')}
                </Text>
              }
            >
              <If when={activeHost()}>
                <HostProvider value={activeHost()!}>
                  <View style={{ gap: 2 }}>
                    <If when={baka()}>
                      {option('baka', 'baka', tr('Local Baka'))}
                      <If when={choice() === 'baka'}>
                        <Text
                          style={{
                            ...resolveSecondaryTextStyle(theme()),
                            color: sheetTone('secondary'),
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
                      <SessionSearch baka={baka} select={existing.set} selected={existing} />
                    </If>
                    {option('new', 'plus', tr('New conversation'))}
                    <If when={choice() === 'new'}>
                      <View style={{ ...row, paddingHorizontal: 10 }}>
                        <Button
                          emphasis="default"
                          label={folder()}
                          icon="folder"
                          disabled={busy() || !!created()}
                          onPress={() => picking.set(true)}
                        />
                        <RoleSelect
                          workspace={workspace}
                          selected={role}
                          disabled={() => busy() || !!created()}
                          select={role.set}
                          clear={() => role.set(null)}
                        />
                      </View>
                      <Text
                        style={{
                          ...resolveSecondaryTextStyle(theme()),
                          color: sheetTone('secondary'),
                          paddingHorizontal: 10,
                        }}
                      >
                        {!role() || role()!.permissions === 'inherit'
                          ? tr('This agent will run with full access.')
                          : roomRoleAccess(role()!.permissions)}
                      </Text>
                    </If>
                  </View>
                  <If when={choice() !== 'human'}>
                    <View style={{ gap: 4, paddingTop: 4 }}>
                      <Text
                        style={{
                          ...resolveSecondaryTextStyle(theme()),
                          color: sheetTone('secondary'),
                        }}
                      >
                        {tr('Agent display name')}
                      </Text>
                      <Input
                        accessibilityLabel={tr('Agent display name')}
                        placeholder={defaultAgentName()}
                        readonly={busy()}
                        value={agentName()}
                        onChange={({ value }) => agentName.set(value)}
                        style={field()}
                        focusStyle={{ borderColor: theme().colors.accent }}
                      />
                    </View>
                  </If>
                </HostProvider>
              </If>
            </If>
          </If>
          <If when={error()}>
            <Text style={{ ...resolveSecondaryTextStyle(theme()), color: sheetTone('danger') }}>
              {error()}
            </Text>
          </If>
        </Scroll>
        <DialogFooter>
          <Button emphasis="quiet" label={tr('Cancel')} disabled={joining()} onPress={close} />
          <Button
            emphasis="primary"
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
  baka(): string | null;
  selected(): AgentSession | null;
  select(session: AgentSession): void;
}) {
  const theme = () => useResolvedTheme();
  const field = useFieldStyle();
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
    void searchRoomAgents((input) => host.query('agent', 'list', input), query()).then(
      (list) => {
        if (current)
          sessions.set(list.filter((s) => !s.archived && !s.incognito && s.id !== props.baka()));
      },
      (reason) => {
        if (current) error.set(String(reason));
      },
    );
  });
  const sheetAccent = () => {
    const t = theme();
    const bg = t.surfaces.sheet.background;
    return resolveReadableToneAcross(
      t.colors.accentText,
      [
        bg,
        resolveOpaqueLayer(t.states.hover, bg),
        resolveOpaqueLayer(t.states.press, bg),
        resolveOpaqueLayer(t.states.selected, bg),
      ],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  return (
    <View style={{ paddingHorizontal: 10, gap: 4 }}>
      <Input
        accessibilityLabel={tr('Search sessions…')}
        placeholder={tr('Search sessions…')}
        value={query()}
        onChange={({ value }) => query.set(value)}
        style={field()}
        focusStyle={{ borderColor: theme().colors.accent }}
      />
      <If when={error()}>
        <Text
          style={{
            ...resolveSecondaryTextStyle(theme()),
            color: resolveReadableToneForeground(
              theme().colors.danger,
              theme().surfaces.sheet.background,
              theme(),
            ),
          }}
        >
          {error()}
        </Text>
      </If>
      <Each of={sessions()} key={(session) => session.id}>
        {(session) => {
          const selected = () => props.selected()?.id === session().id;
          return (
            <Button
              emphasis="bare"
              accessibilityLabel={session().title}
              accessibilityDescription={session().homeRoomTitle ?? undefined}
              selected={selected()}
              onPress={() => props.select(session())}
              style={{
                ...row,
                justifyContent: 'flex-start',
                borderRadius: resolveThemeNominalRadius(theme(), 8),
                paddingHorizontal: 10,
                paddingVertical: 7,
                backgroundColor: selected() ? theme().states.selected : 'transparent',
              }}
              hoverStyle={{ backgroundColor: theme().states.hover }}
              activeStyle={{ backgroundColor: theme().states.press }}
            >
              <Text
                style={{
                  fontSize: FONT_SIZES.body,
                  lineHeight: theme().terminal ? 16 : 20,
                  color: theme().colors.text,
                  flex: 1,
                  numberOfLines: 1,
                }}
              >
                {session().title}
              </Text>
              <RoomHomeLabel title={() => session().homeRoomTitle} />
              <If when={selected()}>
                <Icon name="check" size={14} color={sheetAccent()} />
              </If>
            </Button>
          );
        }}
      </Each>
    </View>
  );
}
