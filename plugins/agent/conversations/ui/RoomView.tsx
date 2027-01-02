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

import { batch, cleanup, computed, platform, signal, type JSX } from 'nsh';
import type { UiRuntime } from '../../../../packages/plugin-sdk/src/workbench.js';
import type { ModelSelection } from '../../../../packages/plugin-sdk/src/index.js';
import type {
  WorkspaceViewInput,
  WorkspaceViewHandle,
} from '../../../../packages/plugin-sdk/src/workspace-view.js';
import type {
  ConversationSessionHandle,
  RecallAnchor,
  RoomWorkspaceInput,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import type { RoomComposerPromptAction } from '../../../../products/maka/workbench/app/RoomComposer';
import { createWindowForeground } from '../../../../products/maka/workbench/app/activation';
import { createRoomWorkspace } from '../../../../products/maka/workbench/app/RoomWorkspace';
import { whenSessionScrollIdle } from '../../../../products/maka/workbench/app/sessionScrollPosition';
import {
  workbenchLayout,
  canDockPreview,
  createPreviewDialog,
} from '../../../../products/maka/workbench/app/Workbench';
import { draftWriteQueue } from '../../../../products/maka/workbench/app/draftWriteQueue';
import { HostProvider, type Host } from '../../../../products/maka/workbench/app/host';
import { ImageViewer } from '../../../../products/maka/workbench/app/ImageViewer';
import { tr } from '../../../../products/maka/workbench/app/locale';
import { createResources } from '../../../../products/maka/workbench/app/stage/resources';
import {
  bindStageShortcuts,
  ResourcePane,
  StageOverlays,
} from '../../../../products/maka/workbench/app/stage/ResourcePane';

export type RoomSidePaneHandle = Pick<
  ConversationSessionHandle,
  'leave' | 'flushDraft' | 'hasUnsavedDraft' | 'refreshSession'
>;

export type RoomSidePaneFactory = (
  options: Pick<WorkspaceViewHandle, 'openLink' | 'openAttachment'> & {
    sessionId: () => string;
    takeRecallAnchor: (sessionId: string) => RecallAnchor | undefined;
    directory: RoomWorkspaceInput['directory'];
    active: () => boolean;
    visible: () => boolean;
    blocked: () => boolean;
    attach: (handle: RoomSidePaneHandle) => void;
    openInMain: (id: string) => void;
    openSession: (id: string | null) => Promise<boolean>;
    openSettings: (model?: ModelSelection, page?: string) => void;
    close: () => void;
    flushSessionDraft?: (sessionId: string) => Promise<boolean>;
    sessionRemoved?: (sessionId: string) => Promise<boolean>;
    sessionChanged?: (sessionId: string) => Promise<void>;
  },
) => JSX.Element;

export function RoomView(props: {
  host: Host;
  runtime?: UiRuntime<JSX.Element> | null;
  input: RoomWorkspaceInput<JSX.Element>;
  renderSide?: RoomSidePaneFactory;
  sideAskMode?: WorkspaceViewInput['selectionAskMode'];
  deliverSidePrompt?: (sessionId: string, action: RoomComposerPromptAction) => boolean;
  registerFind?(owner: {
    sessionId(): string | null;
    canFind(): boolean;
    openFind(): boolean;
  }): () => void;
}) {
  const input = props.input;
  const selected = input.sessionId;
  const sideId = signal<string | null>(null);
  const sideAnchor = signal<RecallAnchor | undefined>(undefined);
  let sideHandle: RoomSidePaneHandle | null = null;

  let sideNavigation = 0;
  const setSide = async (
    next: string | null,
    expectedCurrent?: string,
    anchor?: RecallAnchor,
  ): Promise<boolean> => {
    const current = sideId();
    if (expectedCurrent !== undefined && current !== expectedCurrent) return true;
    if (next === current) {
      if (anchor) sideAnchor.set(anchor);
      return true;
    }
    if (next !== null && next === selected()) return false;
    const generation = ++sideNavigation;
    const valid = () => generation === sideNavigation && sideId() === current;
    if (current !== null && sideHandle) {
      try {
        if (!(await sideHandle.leave(valid))) return false;
      } catch (reason) {
        rooms.report(reason);
        return false;
      }
    }
    if (expectedCurrent !== undefined && sideId() !== expectedCurrent) return true;
    if (current && !(await resources.confirmLeaveSession(current, valid))) return false;
    if (!valid()) return false;
    if (next !== null) rooms.evictRoom(next);
    sideHandle = null;
    batch(() => {
      sideId.set(next);
      sideAnchor.set(anchor);
    });
    return true;
  };

  const resources = createResources(props.host, {
    runtime: props.runtime,
    sessions: () => [
      ...(selected() === null ? [] : [selected()!]),
      ...(sideId() === null ? [] : [sideId()!]),
    ],
    selectionAskMode: (id) =>
      id === sideId()
        ? (props.sideAskMode?.(id) ?? 'draft')
        : id === selected()
          ? 'roomDraft'
          : 'unavailable',
    prompt: (sessionId, action) => {
      const side = sideId();
      const accepted =
        sessionId && side && sessionId === side
          ? (props.deliverSidePrompt?.(sessionId, action) ?? false)
          : (!sessionId || sessionId === selected()) && rooms.deliverPrompt(action);
      if (accepted && action.mode === 'insert') resources.setFullscreen(false);
      return accepted;
    },
    blocked: () => input.blocked() || !input.visible(),
    directory: () => rooms.directory(),
    report: (reason) => rooms.report(reason),
  });
  const previewFullscreen = () =>
    platform.idiom !== 'terminal' &&
    canDockPreview() &&
    resources.shown() &&
    resources.fullscreen();
  const layout = computed(() =>
    workbenchLayout(
      input.sidebarWidth(),
      previewFullscreen() ? 0 : Number(sideId() !== null),
      resources.shown() && !previewFullscreen(),
    ),
  );
  const navigationFits = () => layout().canDock;
  const navigationDocked = () => input.sidebarExpanded() && navigationFits();
  const closeNavigation = () => {
    if (!navigationFits()) input.setSidebarExpanded(false);
  };
  const toggleNavigation = () => input.setSidebarExpanded(!input.sidebarExpanded());
  const previewDocked = () => resources.shown() && canDockPreview();
  const preferredSide = () =>
    previewDocked() && sideId() && resources.selectionConversation()?.sessionId === sideId()
      ? 0
      : -1;
  const canOpenSide = () =>
    Boolean(props.renderSide) && platform.idiom !== 'terminal' && layout().sideLimit > 0;

  const openBeside = (id: string, anchor?: RecallAnchor) => {
    closeNavigation();
    void setSide(id, undefined, anchor).catch(rooms.report);
  };
  const openAgentFromRoom = (id: string) => {
    if (canOpenSide()) openBeside(id);
    else input.openSession(id);
  };
  const toggleAgentFromRoom = (id: string) => {
    if (canOpenSide()) {
      if (sideId() === id) void setSide(null).catch(rooms.report);
      else openBeside(id);
    } else {
      input.openSession(id);
    }
  };

  const foreground = createWindowForeground();
  const rooms = createRoomWorkspace({
    deploymentRevision: () => props.runtime?.source()?.revision,
    host: props.host,
    directory: input.directory,
    selected,
    selectRoom: (id) => {
      if (!input.selectRoom(id)) return false;
      if (preferredSide() >= 0) resources.selectionConversation()?.dismiss();
      return true;
    },
    confirmLeaveSession: resources.confirmLeaveSession,
    agentSession: input.agentSessionId,
    active: input.active,
    visible: () =>
      input.visible() &&
      !layout().sideOverlay &&
      !previewFullscreen() &&
      !(input.sidebarExpanded() && !navigationFits()),
    foreground,
    activeStageContext: (roomId: string) =>
      resources.shown() ? resources.activeStageContext(roomId) : null,
    browser: () => ({
      navigationDocked: navigationDocked(),
      previewDocked: previewDocked(),
      expanded: navigationDocked(),
      hidden: !input.visible(),
      toggle: toggleNavigation,
      sidebarHover: input.sidebarHover,
    }),
    closeNavigation,
    excludedRoomIds: () => {
      const side = sideId();
      const outer = input.besideRoomIds?.() ?? [];
      return side ? [side, ...outer] : outer;
    },
    inspecting: () => sideId(),
    openAgent: openAgentFromRoom,
    toggleAgent: toggleAgentFromRoom,
    openRoom: input.openRoom,
    get openBeside() {
      return input.openRoomBeside;
    },
    openLink: resources.openLink,
    openAttachment: resources.openAttachment,
    openFileSourceRef: resources.openFileSourceRef,
    openDiffSourceRef: resources.openDiffSourceRef,
    openOverlay: resources.openOverlay,
  });
  if (props.registerFind) {
    const canFind = () => input.visible() && !input.blocked?.();
    const openFind = () => {
      if (!canFind()) return false;
      return rooms.openFind();
    };
    const unregister = props.registerFind({
      sessionId: () => selected(),
      canFind,
      openFind,
    });
    cleanup(unregister);
  }
  const sidePanes = computed(() => {
    const id = sideId();
    const factory = props.renderSide;
    if (!id || !factory || platform.idiom === 'terminal') return [];
    return [
      {
        render: () =>
          factory({
            sessionId: () => id,
            takeRecallAnchor(sessionId) {
              if (sessionId !== sideId()) return;
              const anchor = sideAnchor();
              if (anchor) sideAnchor.set(undefined);
              return anchor;
            },
            directory: input.directory,
            openLink: resources.openLink,
            openAttachment: resources.openAttachment,
            active: input.active,
            visible: () =>
              input.visible() &&
              sideId() === id &&
              !previewFullscreen() &&
              !(resources.shown() && !layout().previewDocked) &&
              !(input.sidebarExpanded() && !navigationFits()),
            openInMain: input.openRoom,
            blocked: input.blocked,
            attach: (handle) => {
              sideHandle = handle;
            },
            openSession: (next) => setSide(next),
            openSettings: input.openSettings,
            close: () => void setSide(null),
            flushSessionDraft: input.flushSessionDraft,
            sessionRemoved: input.sessionRemoved,
            sessionChanged: input.sessionChanged,
          }),
      },
    ];
  });

  const closePreview = resources.closePreview;
  bindStageShortcuts(props.runtime ?? undefined, resources, {
    active: () => input.visible(),
    sessionId: () => selected() ?? null,
  });

  const previewDialog = createPreviewDialog({
    shown: resources.shown,
    suppressed: () =>
      !input.visible() || resources.imageViewer() !== null || resources.overlays().length > 0,
  });
  input.attach({
    title: rooms.title,
    overlays: () => (
      <HostProvider value={props.host}>
        {rooms.overlays()}
        <StageOverlays resources={resources} visible={input.visible} />
      </HostProvider>
    ),
    open: rooms.open,
    viewing: rooms.viewing,
    evictRoom: rooms.evictRoom,
    get openBeside() {
      return canOpenSide() && !input.blocked() ? openBeside : undefined;
    },
    sidebar: {
      shown: () => input.sidebarExpanded(),
      toggle: toggleNavigation,
      hover: input.sidebarHover,
    },
    navigation: rooms.navigation,
    navigationExpanded: rooms.navigationExpanded,
    navigationContentHeight: rooms.navigationContentHeight,
    sides: sidePanes,
    closeSide: () => void setSide(null),
    preferredSide,
    previewShown: resources.shown,
    previewFullscreen,
    togglePreviewFullscreen: () => resources.setFullscreen(!resources.fullscreen()),
    previewDialog,
    closePreview,
    preview: (docked) => (
      <HostProvider value={props.host}>
        <Each of={resources.sessionId() ? [resources.sessionId()!] : []} key={(id) => id}>
          {() => (
            <ResourcePane
              resources={resources}
              docked={docked()}
              sidebarDocked={navigationDocked()}
              openBesideSession={
                canOpenSide() && !input.blocked()
                  ? (targetSessionId) => {
                      openBeside(targetSessionId);
                      return true;
                    }
                  : undefined
              }
            />
          )}
        </Each>
      </HostProvider>
    ),
    async flush() {
      await rooms.flush();
      if (sideId() !== null && sideHandle) {
        if ((await sideHandle.flushDraft?.()) === false)
          throw new Error(tr('Could not save the draft.'));
      }
      await draftWriteQueue.drainAll(props.host);
      await whenSessionScrollIdle();
    },
    async leave(current = () => true) {
      const side = sideId();
      const room = selected();
      const valid = () => current() && side === sideId() && room === selected();
      if (side !== null && sideHandle) {
        if (!(await sideHandle.leave(valid))) return false;
      }
      await rooms.flushForLeave();
      if (!valid()) return false;
      if (side && !(await resources.confirmLeaveSession(side, valid))) return false;
      if (!valid() || (room !== null && !(await resources.confirmLeaveSession(room, valid))))
        return false;
      return valid();
    },
    sidePane: () => ({
      sessionId: sideId,
      handle: () => sideHandle,
      close: (expected) => setSide(null, expected),
    }),
  });

  return (
    <HostProvider value={props.host}>
      {rooms.content()}
      <Each
        of={input.visible() && resources.imageViewer() ? [resources.imageViewer()!] : []}
        key={(viewer) => viewer}
      >
        {(viewer) => {
          const current = viewer();
          return (
            <ImageViewer
              images={current.gallery ? current.gallery.images : [current.image]}
              selection={current.selection}
              close={current.close}
            />
          );
        }}
      </Each>
    </HostProvider>
  );
}
