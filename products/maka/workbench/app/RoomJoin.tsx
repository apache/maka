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

import { cleanup, effect, Scroll, signal, Text, View } from 'nsh';
import type {
  AgentCreated,
  AgentSession,
  AgentWorkspaceSelection,
} from '../../../../packages/plugin-sdk/src/index.js';
import { searchSessions, useHost, type Output } from './host';
import { Icon } from './Icon';
import { tr } from './locale';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { RoleSelect } from './RoleSelect';
import type { RoleSummary } from './roleSettingsState';
import { roomInviteNavigation } from './roomInviteNavigation';
import { roomResult, workspaceTailName } from './roomMessage';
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
import { WorkspacePicker } from './WorkspacePicker';

type Props = {
  initialWorkspace(): string | undefined;
  defaultName(): string;
  open(id: string): Promise<boolean>;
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
  const host = useHost();
  const uri = signal(props.uri);
  const preview = signal<Preview | null>(null);
  const bot = signal<string | null>(null);
  const busy = signal(false);
  const error = signal('');
  const name = signal<string | null>(null);
  const displayName = () => (name() ?? props.defaultName()).trim();
  const choice = signal<Choice>('human');
  const existing = signal<AgentSession | null>(null);
  const role = signal<RoleSummary | null>(null);
  const path = props.initialWorkspace();
  const workspace = signal<AgentWorkspaceSelection | null>(
    path ? { kind: 'directory', path } : null,
  );
  const picking = signal(false);
  const created = signal<string | null>(null);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const close = () => roomInviteNavigation.set(null);
  const open = async (sessionId: string) => {
    if (alive && (await props.open(sessionId)) && alive) close();
  };
  const submit = async () => {
    if (busy()) return;
    busy.set(true);
    error.set('');
    try {
      const room = preview();
      if (!room) {
        const result = await host.query('agent', 'previewRoomInvite', { uri: uri().trim() });
        if (result.sessionId) await open(result.sessionId);
        else {
          if (result.mode === 'collaborate') {
            const head = await host.query('agent', 'botOutbox', { limit: 0 });
            bot.set(head.sessionId ?? null);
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
            if (result.kind !== 'created') throw new Error(result.reason ?? result.kind);
            created.set(result.session.id);
          }
          sessionId = created()!;
          break;
        }
      }
      const joined = roomResult<Output<'agent', 'joinRoom'>>(
        (await host.control('joinRoom', { uri: uri().trim(), name: displayName(), sessionId }))
          .reply,
      );
      await open(joined.sessionId);
    } catch (reason) {
      error.set(reason instanceof Error ? reason.message : String(reason));
    } finally {
      busy.set(false);
    }
  };
  if (props.uri) void submit();
  const canSubmit = () =>
    !busy() &&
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
        onPress={() => choice.set(value)}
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
          if (!busy() || !preview()) close();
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
                value={name() ?? props.defaultName()}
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
                      {tr('Members can wake your Baka with its current conversation and tools.')}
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
                </If>
              </View>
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
            disabled={busy() && !!preview()}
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
      <If when={picking()}>
        <WorkspacePicker
          instance={1}
          current={picking}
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
      />
      <Scroll style={{ maxHeight: 148 }}>
        <Each of={sessions()} key={(s) => s.id}>
          {(s) => (
            <Button
              accessibilityLabel={s().title}
              onPress={() => props.select(s())}
              style={{ ...row, padding: 6 }}
              hoverStyle={{ backgroundColor: stateLayer('hover') }}
              activeStyle={{ backgroundColor: stateLayer('press') }}
            >
              <Text style={[{ ...captionTextStyle, color: C.text, flex: 1 }, { numberOfLines: 1 }]}>
                {s().title}
              </Text>
              <If when={props.selected()?.id === s().id}>
                <Icon name="check" size={14} color={C.accentText} />
              </If>
            </Button>
          )}
        </Each>
      </Scroll>
      <If when={error()}>
        <Text style={{ ...captionTextStyle, color: C.danger }}>{error()}</Text>
      </If>
    </View>
  );
}
