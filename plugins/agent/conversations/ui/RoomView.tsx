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

import { computed, cleanup, effect, keymap, platform, signal, View, type JSX } from 'nsh';
import type { UiRuntime } from '../../../../packages/plugin-sdk/src/workbench.js';
import type { ModelSelection } from '../../../../packages/plugin-sdk/src/index.js';
import type { WorkspaceViewInput } from '../../../../packages/plugin-sdk/src/workspace-view.js';
import type {
  ConversationSessionHandle,
  RoomWorkspaceInput,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import type { RoomComposerPromptAction } from '../../../../products/maka/workbench/app/RoomComposer';
import { createWindowForeground } from '../../../../products/maka/workbench/app/activation';
import { createRoomWorkspace } from '../../../../products/maka/workbench/app/RoomWorkspace';
import { whenSessionScrollIdle } from '../../../../products/maka/workbench/app/sessionScrollPosition';
import {
  Workbench,
  workbenchLayout,
  canDockPreview,
  createPreviewDialog,
  createSidebarHover,
  isCompactViewport,
} from '../../../../products/maka/workbench/app/Workbench';
import { HostProvider, type Host } from '../../../../products/maka/workbench/app/host';
import { ImageViewer } from '../../../../products/maka/workbench/app/ImageViewer';
import {
  WindowDialog,
  dialogMotionProps,
} from '../../../../products/maka/workbench/app/ModalDialog';
import { C, Header } from '../../../../products/maka/workbench/app/ui';
import {
  floatingSidebarDialogTop,
  PANEL_INSET,
  topChromeBar,
} from '../../../../products/maka/workbench/app/chrome';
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

export type RoomSidePaneFactory = (options: {
  sessionId: () => string;
  active: () => boolean;
  visible: () => boolean;
  blocked: () => boolean;
  attach: (handle: RoomSidePaneHandle) => void;
  openSession: (id: string | null) => Promise<boolean>;
  openSettings: (model?: ModelSelection, page?: string) => void;
  close: () => void;
  flushSessionDraft?: (sessionId: string) => Promise<boolean>;
  sessionRemoved?: (sessionId: string) => Promise<boolean>;
  sessionChanged?: (sessionId: string) => Promise<void>;
}) => JSX.Element;

export function RoomView(props: {
  host: Host;
  runtime?: UiRuntime<JSX.Element> | null;
  input: RoomWorkspaceInput<JSX.Element>;
  renderAgentSide?: RoomSidePaneFactory;
  sideAskMode?: WorkspaceViewInput['selectionAskMode'];
  deliverSidePrompt?: (sessionId: string, action: RoomComposerPromptAction) => boolean;
  registerFind?(handler: () => boolean): () => void;
}) {
  const input = props.input;
  const selected = input.sessionId;
  const sideAgentId = signal<string | null>(null);
  let sideHandle: RoomSidePaneHandle | null = null;

  let sideNavigation = 0;
  const setSideAgent = async (next: string | null, expectedCurrent?: string): Promise<boolean> => {
    const current = sideAgentId();
    if (expectedCurrent !== undefined && current !== expectedCurrent) return true;
    if (next === current) return true;
    const generation = ++sideNavigation;
    const valid = () => generation === sideNavigation && sideAgentId() === current;
    if (current !== null && sideHandle) {
      try {
        if (!(await sideHandle.leave(valid))) return false;
      } catch {
        return false;
      }
    }
    if (expectedCurrent !== undefined && sideAgentId() !== expectedCurrent) return true;
    if (current && !(await resources.confirmLeaveSession(current, valid))) return false;
    if (!valid()) return false;
    if (next === null) sideHandle = null;
    sideAgentId.set(next);
    return true;
  };

  const resources = createResources(props.host, {
    runtime: props.runtime,
    sessions: () => [
      ...(selected() === null ? [] : [selected()!]),
      ...(sideAgentId() === null ? [] : [sideAgentId()!]),
    ],
    selectionAskMode: (id) =>
      id === sideAgentId()
        ? (props.sideAskMode?.(id) ?? 'draft')
        : id === selected()
          ? 'roomDraft'
          : 'unavailable',
    prompt: (sessionId, action) => {
      const side = sideAgentId();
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
      previewFullscreen() ? 0 : Number(sideAgentId() !== null),
      resources.shown() && !previewFullscreen(),
    ),
  );
  const navigationFits = () => layout().canDock;
  const navigationDocked = () => input.sidebarExpanded() && navigationFits();
  const floatingNavigation = signal(false);
  const sidebarHover = createSidebarHover(
    () =>
      !input.sidebarExpanded() &&
      navigationFits() &&
      !floatingNavigation() &&
      input.active() &&
      input.visible() &&
      !input.blocked(),
  );
  const closeNavigation = () => {
    floatingNavigation.set(false);
    if (isCompactViewport()) input.setSidebarExpanded(false);
  };
  const toggleNavigation = () => {
    if (input.blocked() || !input.active() || !input.visible()) return;
    sidebarHover?.close();
    if (navigationFits() || isCompactViewport()) {
      input.setSidebarExpanded(!input.sidebarExpanded());
    } else {
      floatingNavigation.set(!floatingNavigation());
    }
  };
  const previewDocked = () => resources.shown() && canDockPreview();
  const preferredSide = () =>
    previewDocked() &&
    sideAgentId() &&
    resources.selectionConversation()?.sessionId === sideAgentId()
      ? 0
      : -1;
  const canOpenSideAgent = () =>
    Boolean(props.renderAgentSide) && platform.idiom !== 'terminal' && layout().sideLimit > 0;

  // Hidden, Rooms only drops its floating navigation: the sidebar it shares with Conversations
  // is not its to collapse.
  effect(() => {
    if (!input.active() || !input.visible()) floatingNavigation.set(false);
    else if (navigationFits()) closeNavigation();
  });

  const openAgentFromRoom = (id: string) => {
    void (async () => {
      try {
        const { session } = await props.host.query('agent', 'observe', { sessionId: id });
        if (session.kind === 'room') {
          await rooms.open(id);
          return;
        }
      } catch {
        // Fall through to opening as an Agent session.
      }
      if (canOpenSideAgent()) {
        await setSideAgent(id);
      } else {
        input.openSession(id);
      }
    })();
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
      !(isCompactViewport() && input.sidebarExpanded()),
    foreground,
    activeStageContext: (roomId: string) =>
      resources.shown() ? resources.activeStageContext(roomId) : null,
    browser: () => ({
      navigationDocked: navigationDocked(),
      previewDocked: previewDocked(),
      expanded: navigationDocked(),
      hidden: !input.visible() || floatingNavigation(),
      toggle: toggleNavigation,
      ...(sidebarHover && { sidebarHover: sidebarHover.hover }),
    }),
    closeNavigation,
    inspecting: () => sideAgentId(),
    openAgent: openAgentFromRoom,
    openSettings: input.openSettings,
    openLink: resources.openLink,
    openAttachment: resources.openAttachment,
  });
  if (props.registerFind) {
    const openFind = () => {
      if (!input.visible() || input.blocked?.()) return false;
      return rooms.openFind();
    };
    const unregister = props.registerFind(openFind);
    cleanup(unregister);
  }
  input.attach({
    title: rooms.title,
    overlays: () => (
      <HostProvider value={props.host}>
        <StageOverlays resources={resources} visible={input.visible} />
      </HostProvider>
    ),
    open: rooms.open,
    sidebar: {
      shown: () =>
        navigationDocked() ||
        floatingNavigation() ||
        (isCompactViewport() && input.sidebarExpanded()),
      toggle: toggleNavigation,
      ...(sidebarHover && { hover: sidebarHover.hover }),
    },
    async flush() {
      await rooms.flush();
      if (sideAgentId() !== null && sideHandle) {
        try {
          await sideHandle.leave();
        } catch {
          // Best-effort flush when leaving the Room workspace.
        }
      }
      await whenSessionScrollIdle();
    },
    async leave(current = () => true) {
      const side = sideAgentId();
      const room = selected();
      const valid = () => current() && side === sideAgentId() && room === selected();
      if (side !== null && sideHandle) {
        if (!(await sideHandle.leave(valid))) return false;
      }
      await rooms.flush();
      if (side && !(await resources.confirmLeaveSession(side, valid))) return false;
      if (!valid() || (room !== null && !(await resources.confirmLeaveSession(room, valid))))
        return false;
      return valid() && (side === null || !sideHandle?.hasUnsavedDraft?.());
    },
    agentPane: () => ({
      sessionId: sideAgentId,
      handle: () => sideHandle,
      close: (expected) => setSideAgent(null, expected),
    }),
  });

  const sidePanes = computed(() => {
    const id = sideAgentId();
    const factory = props.renderAgentSide;
    if (!id || !factory || platform.idiom === 'terminal') return [];
    return [
      {
        render: () =>
          factory({
            sessionId: () => sideAgentId() ?? id,
            active: input.active,
            visible: () => input.visible() && sideAgentId() !== null,
            blocked: input.blocked,
            attach: (handle) => {
              sideHandle = handle;
            },
            openSession: async (next) => {
              if (next === null) return setSideAgent(null);
              openAgentFromRoom(next);
              return true;
            },
            openSettings: input.openSettings,
            close: () => void setSideAgent(null),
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
  return (
    <HostProvider value={props.host}>
      <Workbench
        sidebarHover={sidebarHover}
        expanded={input.sidebarExpanded}
        sidebarWidth={input.sidebarWidth}
        setSidebarWidth={input.setSidebarWidth}
        navigationLabel={tr('Rooms')}
        visible={input.visible}
        closeDrawer={closeNavigation}
        closeSide={() => void setSideAgent(null)}
        previewShown={resources.shown}
        previewFullscreen={previewFullscreen}
        togglePreviewFullscreen={() => resources.setFullscreen(!resources.fullscreen())}
        previewDialog={previewDialog}
        closePreview={closePreview}
        sides={sidePanes}
        preferredSide={preferredSide}
        navigation={() => rooms.navigation(input.modeSwitch())}
        preview={(docked) => (
          <Each of={resources.sessionId() ? [resources.sessionId()!] : []} key={(id) => id}>
            {() => (
              <ResourcePane
                resources={resources}
                docked={docked()}
                sidebarDocked={navigationDocked()}
              />
            )}
          </Each>
        )}
      >
        {rooms.content()}
      </Workbench>
      <WindowDialog
        {...dialogMotionProps()}
        open={input.visible() && !navigationFits() && !isCompactViewport() && floatingNavigation()}
        onOpenChange={closeNavigation}
        style={{
          flex: 1,
          paddingTop: floatingSidebarDialogTop(),
          backgroundColor: C.scrim,
        }}
      >
        <View style={{ flex: 1, width: '100%', maxWidth: 320, backgroundColor: C.chrome }}>
          <View style={{ paddingTop: topChromeBar ? 0 : PANEL_INSET }}>
            <Header
              title={tr('Rooms')}
              browser={{
                navigationDocked: false,
                previewDocked: false,
                expanded: true,
                hidden: false,
                toggle: closeNavigation,
                close: closeNavigation,
              }}
              commands={() => {}}
            />
          </View>
          {rooms.navigation(input.modeSwitch())}
        </View>
      </WindowDialog>
      <Each
        of={input.visible() && resources.imageViewer() ? [resources.imageViewer()!] : []}
        key={(viewer) => viewer}
      >
        {(viewer) => <ImageViewer images={[viewer().image]} close={viewer().close} />}
      </Each>
    </HostProvider>
  );
}
