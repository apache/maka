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

import { host as nativeHost } from 'maka/host';
import { cleanup, effect, platform, signal, View, type JSX } from 'nsh';
import type { AgentSession } from '../../../../packages/plugin-sdk/src/index.js';
import type {
  UiCommandContext,
  UiExports,
  UiModule,
  UiEmbeddedViewProps,
} from '../../../../packages/plugin-sdk/src/workbench.js';
import {
  conversationNavigationView,
  conversationSessionView,
  conversationPreviewView,
  roomWorkspaceView,
  type RoomWorkspaceInput,
  type ConversationNavigationInput,
  type ConversationSessionInput,
  type SessionViewInput,
  type FloatingSessionInput,
  type ConversationPreviewInput,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { createConversationUi, SessionSurface, type ConversationWindow } from './SessionSurface';
import { resourceSessions } from '../../../../products/maka/workbench/app/floating/FloatingOverlayController';
import { createWindowForeground } from '../../../../products/maka/workbench/app/activation';
import { StageComposerOutlet } from '../../../../products/maka/workbench/app/StageFloatingComposer';
import { invokeFocusedConversation } from '../../../../products/maka/workbench/app/conversationCommands';
import type { WorkspaceViewHandle } from '../../../../packages/plugin-sdk/src/workspace-view.js';
import { RoomView } from './RoomView';
import {
  createHost,
  HostProvider,
  type Output,
} from '../../../../products/maka/workbench/app/host';
import { initializeComposerToolbar } from '../../../../products/maka/workbench/app/composerToolbar';
import { initializeSidebarPreferences } from '../../../../products/maka/workbench/app/sidebarPreferences';
import { whenSessionScrollIdle } from '../../../../products/maka/workbench/app/sessionScrollPosition';
import {
  createRoomPeople,
  RoomTimeline,
} from '../../../../products/maka/workbench/app/RoomWorkspace';
import { qualifiedRoomSession } from '../../../../products/maka/workbench/app/roomMessage';
import type { RoomComposerHandle } from '../../../../products/maka/workbench/app/RoomComposer';
import { ConversationSkeleton } from '../../../../products/maka/workbench/app/Loading';
import { RegionEmptyError } from '../../../../products/maka/workbench/app/Feedback';
import { tr } from '../../../../products/maka/workbench/app/locale';
import { IconButton } from '@maka-agent/ui';
import { Header } from '../../../../products/maka/workbench/app/WorkbenchHeader';
import { createText, errorText, UiError } from '../../../../products/maka/workbench/app/text';

type JoinedRoom = Output<'agent', 'joinedRooms'>['rooms'][number];
type SessionMetadataItem = Output<'agent', 'sessionMetadata'>['sessions'][number];
type SplitTarget = SessionMetadataItem | JoinedRoom;
const isJoinedRoom = (target: SplitTarget): target is JoinedRoom =>
  typeof (target as JoinedRoom).membershipId === 'string';
const splitId = (target: SplitTarget) => (isJoinedRoom(target) ? target.sessionId : target.id);

export const activate: UiModule<JSX.Element>['activate'] = (context) => {
  const host = createHost(context.application);
  initializeComposerToolbar();
  initializeSidebarPreferences();
  const sides = signal<ReturnType<typeof createConversationUi>[]>([]);
  const rooms = signal<
    {
      id: string;
      viewing(sessionId: string): boolean;
      flush(): Promise<void>;
      deliverPrompt(action: Parameters<typeof views.deliverPrompt>[0]): boolean;
    }[]
  >([]);
  const floating = signal<FloatingSessionInput | null>(null);
  type RoomFindOwner = {
    sessionId(): string | null;
    canFind(): boolean;
    openFind(): boolean;
  };
  const roomFindOwners = signal<RoomFindOwner[]>([]);
  const registerRoomFind = (entry: RoomFindOwner) => {
    roomFindOwners.set([...roomFindOwners(), entry]);
    return () => {
      roomFindOwners.set(roomFindOwners().filter((candidate) => candidate !== entry));
    };
  };
  const roomFindOwner = (sessionId: string | null) => {
    if (!sessionId) return undefined;
    return roomFindOwners().find((entry) => entry.sessionId() === sessionId && entry.canFind());
  };
  const window: ConversationWindow = {
    workspace: signal<WorkspaceViewHandle | null>(null),
    forwardTarget(sessionId) {
      const visible = owner(sessionId);
      if (visible) return visible.forwardTarget(sessionId);
      for (const pane of [views, ...sides()]) {
        const target = pane.forwardTarget(sessionId);
        if (target !== null) return target;
      }
      return null;
    },
    sessions: () =>
      resourceSessions(
        [
          ...[views, ...sides()].flatMap((pane) => {
            const id = pane.sessionId();
            return id === null ? [] : [id];
          }),
          ...rooms().map((room) => room.id),
        ],
        floating(),
      ),
    sideViewing: (id) =>
      sides().some((pane) => pane.viewing(id)) || rooms().some((room) => room.viewing(id)),
    command: (id) => {
      const panes = [views, ...sides()];
      const focusedPane = panes.find((pane) => pane.focused());
      if (focusedPane) {
        focusedPane.command(id);
        return;
      }
      if (id === 'find') {
        const activeRoom = roomFindOwners().find((entry) => entry.canFind());
        if (activeRoom?.openFind()) return;
      }
      invokeFocusedConversation(panes, id);
    },
    fileDropTarget: (sessionId) => owner(sessionId)?.fileDropTarget() ?? null,
    chatDropTargets: () =>
      [views, ...sides()].flatMap((pane) => {
        const target = pane.chatDropTarget();
        return target ? [target] : [];
      }),
    selectionAskMode: (sessionId) =>
      owner(sessionId)?.selectionAskMode() ??
      (rooms().some((room) => room.id === sessionId) ? 'roomDraft' : 'unavailable'),
    prompt: (sessionId, action) => {
      if (sessionId) {
        const exactPane = owner(sessionId);
        if (exactPane) return exactPane.deliverPrompt(action);
        const exactRoom = rooms().find((room) => room.id === sessionId);
        if (exactRoom) {
          const inserted = exactRoom.deliverPrompt(action);
          if (inserted && action.mode === 'insert') window.workspace()?.setFullscreen?.(false);
          return inserted;
        }
        return false;
      }
      const fallbackPane = [views, ...sides()].find((pane) => pane.sessionId() !== null);
      if (fallbackPane) return fallbackPane.deliverPrompt(action);
      return rooms()[0]?.deliverPrompt(action) ?? false;
    },
  };
  const views = createConversationUi(context, host, window);
  const owner = (sessionId: string | null) =>
    [views, ...sides()].find((pane) => pane.sessionId() === sessionId);
  const Navigation = (props: { input: ConversationNavigationInput<JSX.Element> }) =>
    views.navigation(props.input);
  const AgentSide = (props: { input: ConversationSessionInput }) => {
    const side = createConversationUi(context, host, window, {
      browsing: views.browsing,
      bakaSession: views.bakaSession,
    });
    sides.set([...sides(), side]);
    cleanup(() => sides.set(sides().filter((pane) => pane !== side)));
    return side.session(props.input);
  };
  const SplitHeader = (props: { title: string; close(): void; openInMain?(): void }) => (
    <Header
      title={props.title}
      commands={() => {}}
      actions={
        props.openInMain && (
          <IconButton icon="expand" label={tr('Open in main pane')} onPress={props.openInMain} />
        )
      }
      browser={{
        navigationDocked: true,
        previewDocked: false,
        expanded: true,
        hidden: false,
        toggle() {},
        close: props.close,
      }}
    />
  );
  type SplitProps = {
    input: ConversationSessionInput;
    workspace(): Pick<
      WorkspaceViewHandle,
      'openLink' | 'openAttachment' | 'confirmLeaveSession'
    > | null;
  };
  const RoomSide = (
    props: SplitProps & {
      room(): SplitTarget;
      refresh(): Promise<void>;
    },
  ) => {
    const { shell } = props.input;
    const room = props.room();
    const guest = isJoinedRoom(room) ? room : undefined;
    const id = splitId(room);
    const directory = guest ? undefined : shell.roomDirectory;
    const people = createRoomPeople(host, directory);
    const foreground = createWindowForeground();
    const title = () => props.room().title;
    const guestLocalSessionId = () => {
      const current = props.room();
      return isJoinedRoom(current) ? (current.localSessionId ?? undefined) : undefined;
    };
    let composer: RoomComposerHandle | null = null;
    const pane = {
      id,
      viewing: (sessionId: string) =>
        sessionId === id && (shell.paneVisible?.() ?? shell.visible()) && foreground(),
      flush: () => composer?.flush() ?? Promise.resolve(),
      flushForLeave: () => composer?.flushForLeave() ?? Promise.resolve(),
      deliverPrompt: (action: Parameters<typeof views.deliverPrompt>[0]) =>
        composer?.deliverPrompt(action) ?? false,
    };
    rooms.set([...rooms(), pane]);
    cleanup(() => rooms.set(rooms().filter((room) => room !== pane)));
    const hasUnsavedDraft = () => composer?.hasUnsavedDraft() ?? false;
    props.input.attach({
      title,
      kind: (sessionId) =>
        sessionId === id ? Promise.resolve('room') : views.sessionHandle.kind(sessionId),
      openBaka: views.sessionHandle.openBaka,
      hasUnsavedDraft,
      async flushDraft() {
        await pane.flush();
        return !hasUnsavedDraft();
      },
      async refreshSession(sessionId) {
        if (sessionId === id) await props.refresh();
      },
      async leave(current = () => true) {
        if (!rooms().includes(pane)) return current();
        await pane.flushForLeave();
        const valid = () => current() && rooms().includes(pane) && !hasUnsavedDraft();
        if (!valid()) return false;
        const confirmed = await props.workspace()?.confirmLeaveSession?.(id, valid);
        return confirmed !== false && valid();
      },
    });
    return (
      <View style={{ flex: 1, minHeight: 0 }}>
        <SplitHeader
          title={title()}
          close={shell.closePane!}
          openInMain={shell.openInMain && (() => shell.openInMain!(id))}
        />
        <RoomTimeline
          deploymentRevision={() => context.runtime.source()?.revision}
          sessionId={id}
          guest={guest}
          guestLocalSessionId={guest ? guestLocalSessionId : undefined}
          onGuestUnavailable={guest ? props.refresh : undefined}
          localOwner={
            !guest &&
            Boolean(host.rootId) &&
            platform.os !== 'web' &&
            host.rootId === nativeHost.rootId
          }
          host={host}
          directory={directory}
          visible={shell.paneVisible ?? shell.visible}
          foreground={foreground}
          title={title}
          workspacePath={!isJoinedRoom(room) ? () => room.workspacePath ?? undefined : undefined}
          name={people.name}
          resolveNames={people.resolveNames}
          rememberParticipants={people.rememberParticipants}
          searchSessions={people.searchSessions}
          openAgent={(id) => void shell.openSession(id)}
          openLink={async (target, restoreFocus) => {
            const workspace = props.workspace();
            if (!workspace) throw new Error(tr('Workspace preview is unavailable.'));
            await workspace.openLink(id, target, restoreFocus);
          }}
          openAttachment={
            guest
              ? undefined
              : (attachment) => {
                  props.workspace()?.openAttachment?.(attachment);
                }
          }
          attach={(handle) => {
            composer = handle;
          }}
          attachFind={(handler) =>
            registerRoomFind({
              sessionId: () => id,
              canFind: () => (shell.paneVisible ?? shell.visible)() && !shell.blocked(),
              openFind: handler,
            })
          }
        />
      </View>
    );
  };
  const Split = (props: SplitProps) => {
    const { shell } = props.input;
    const target = signal<SplitTarget | null>(null);
    const failure = createText();
    let revision = 0;
    cleanup(() => {
      revision++;
    });
    const resolve = async () => {
      const sessionId = shell.sessionId();
      const request = ++revision;
      if (!sessionId) return;
      const current = () => request === revision && shell.sessionId() === sessionId;
      failure.set('');
      try {
        let next: SplitTarget;
        if (qualifiedRoomSession(sessionId)) {
          const { rooms } = await host.query('agent', 'joinedRooms', {});
          const guest = rooms.find((room) => room.sessionId === sessionId);
          if (!guest) throw new UiError('Could not open the conversation.');
          next = guest;
        } else {
          const meta = (await host.query('agent', 'sessionMetadata', { sessionIds: [sessionId] }))
            .sessions[0];
          if (!meta) throw new UiError('Could not open the conversation.');
          next = meta;
        }
        if (current()) target.set(next);
      } catch (reason) {
        if (!current()) return;
        target.set(null);
        failure.set(errorText(reason, 'Could not open the conversation.'));
      }
    };
    effect(() => void resolve());
    const agentId = () => {
      const current = target();
      return current && !isJoinedRoom(current) && current.kind === 'agent' ? current.id : null;
    };
    const ready = () => {
      const current = target();
      return current && (agentId() !== null || splitId(current) === shell.sessionId());
    };
    const agentInput = {
      ...props.input,
      shell: { ...shell, sessionId: agentId },
    };
    return (
      <If
        when={ready()}
        else={
          <View style={{ flex: 1 }}>
            <SplitHeader title="" close={shell.closePane!} />
            <If when={failure()} else={<ConversationSkeleton />}>
              <RegionEmptyError tone="danger" title={failure()!} retry={resolve} />
            </If>
          </View>
        }
      >
        <If when={!agentId()} else={<AgentSide input={agentInput} />}>
          <Each
            of={(props.input.active?.() ?? true) ? [target()!] : []}
            key={(room) => (isJoinedRoom(room) ? room.membershipId : room.id)}
          >
            {(room) => (
              <RoomSide
                room={room}
                input={props.input}
                workspace={props.workspace}
                refresh={resolve}
              />
            )}
          </Each>
        </If>
      </If>
    );
  };
  const Session = (props: { input: ConversationSessionInput }) => {
    const { shell } = props.input;
    if (!shell.closePane) {
      return views.session({
        ...props.input,
        attach(handle) {
          props.input.attach({
            ...handle,
            floatingComposer: () => (
              <StageComposerOutlet
                sessionId={() => window.workspace()?.stageSessionId?.() ?? null}
                primary={handle}
                resolve={(id) => owner(id)?.sessionHandle}
              />
            ),
          });
        },
      });
    }
    if (props.input.compact) return <AgentSide input={props.input} />;
    return <Split input={props.input} workspace={window.workspace} />;
  };
  const Preview = (props: { input: ConversationPreviewInput }) => views.preview(props.input);
  const commands: UiExports<JSX.Element> = Object.fromEntries(
    [
      'commands',
      'browse',
      'sessions',
      'find',
      'new',
      'baka',
      'workspace',
      'models',
      'settings',
      'memory',
      'skills',
      'mcp',
      'roles',
      'files',
      'compact',
      'goal',
      'copy',
      'latest',
      'history-focus',
      'activity-focus',
      'stop',
      'queue',
    ].map((id) => [
      id,
      {
        kind: 'command' as const,
        enabled: (input: UiCommandContext) => {
          const pane = owner(input.sessionId);
          if (pane) return pane.enabled(id);
          if (id === 'find') return roomFindOwner(input.sessionId) !== undefined;
          return false;
        },
        run: (input: UiCommandContext) => {
          const pane = owner(input.sessionId);
          if (pane) return pane.run(id, input.argument);
          if (id === 'find') {
            roomFindOwner(input.sessionId)?.openFind();
          }
        },
      },
    ]),
  );
  return {
    exports: {
      ...commands,
      rooms: {
        kind: 'view',
        contract: roomWorkspaceView.id,
        render({
          input,
          runtime,
        }: UiEmbeddedViewProps<RoomWorkspaceInput<JSX.Element>, JSX.Element>) {
          return (
            <RoomView
              host={host}
              runtime={runtime}
              input={input}
              sideAskMode={window.selectionAskMode}
              deliverSidePrompt={(sessionId, action) => window.prompt?.(sessionId, action) ?? false}
              registerFind={registerRoomFind}
              renderSide={(side) => (
                <HostProvider value={host}>
                  <Split
                    workspace={() => side}
                    input={{
                      active: side.active,
                      attach: side.attach,
                      shell: {
                        sessionId: side.sessionId,
                        takeRecallAnchor: side.takeRecallAnchor,
                        roomDirectory: side.directory,
                        visible: side.visible,
                        paneVisible: side.visible,
                        blocked: side.blocked,
                        connectionLost: () => false,
                        openSession: side.openSession,
                        openInMain: side.openInMain,
                        openSettings: (model, page) => side.openSettings(model, page),
                        sidebarShown: () => true,
                        sidebarDocked: () => true,
                        previewDocked: () => false,
                        showSidebar() {},
                        hideSidebar() {},
                        dismissRoute: () => false,
                        closePane: side.close,
                        flushSessionDraft: side.flushSessionDraft,
                        sessionRemoved: side.sessionRemoved,
                        sessionChanged: side.sessionChanged,
                      },
                    }}
                  />
                </HostProvider>
              )}
            />
          );
        },
      },
      navigation: {
        kind: 'view',
        contract: conversationNavigationView.id,
        render({
          input,
        }: UiEmbeddedViewProps<ConversationNavigationInput<JSX.Element>, JSX.Element>) {
          return (
            <HostProvider value={host}>
              <Navigation input={input} />
            </HostProvider>
          );
        },
      },
      session: {
        kind: 'view',
        contract: conversationSessionView.id,
        render({ input }: UiEmbeddedViewProps<SessionViewInput, JSX.Element>) {
          if ('chrome' in input) {
            floating.set(input);
            cleanup(() => floating.update((current) => (current === input ? null : current)));
          }
          return (
            <HostProvider value={host}>
              {'chrome' in input ? (
                <SessionSurface input={input} host={host} workspace={window.workspace} />
              ) : (
                <Session input={input} />
              )}
            </HostProvider>
          );
        },
      },
      preview: {
        kind: 'view',
        contract: conversationPreviewView.id,
        render({ input }: UiEmbeddedViewProps<ConversationPreviewInput, JSX.Element>) {
          return (
            <HostProvider value={host}>
              <Preview input={input} />
            </HostProvider>
          );
        },
      },
    },
    prepareReload: async () => {
      await Promise.all([
        ...sides().map((pane) => pane.prepareReload()),
        ...rooms().map((room) => room.flush()),
      ]);
      const result = await views.prepareReload();
      await whenSessionScrollIdle();
      return result;
    },
  };
};
