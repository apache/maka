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

import { effect, keymap, platform, signal, View, type JSX } from 'nsh';
import type { RoomWorkspaceInput } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { createRoomWorkspace } from '../../../../products/maka/workbench/app/RoomWorkspace';
import {
  Workbench,
  canDockBrowser,
  canDockPreview,
  createPreviewDialog,
  createSidebarHover,
  isCompactViewport,
  sidePaneRoom,
} from '../../../../products/maka/workbench/app/Workbench';
import { HostProvider, type Host } from '../../../../products/maka/workbench/app/host';
import { ImageViewer } from '../../../../products/maka/workbench/app/ImageViewer';
import { WindowDialog } from '../../../../products/maka/workbench/app/ModalDialog';
import { C, Header } from '../../../../products/maka/workbench/app/ui';
import {
  floatingSidebarDialogTop,
  PANEL_INSET,
  topChromeBar,
} from '../../../../products/maka/workbench/app/chrome';
import { tr } from '../../../../products/maka/workbench/app/locale';
import { createResources } from '../../../workspace/workspace-files/ui/resources';
import { ResourcePane } from '../../../workspace/workspace-files/ui/ResourcePane';

export type RoomSidePaneHandle = {
  leave(): Promise<boolean>;
  flushDraft?(): Promise<boolean>;
  refreshSession?(sessionId: string): Promise<void>;
};

export type RoomSidePaneFactory = (options: {
  sessionId: () => string;
  active: () => boolean;
  visible: () => boolean;
  blocked: () => boolean;
  attach: (handle: RoomSidePaneHandle) => void;
  openSession: (id: string | null) => Promise<boolean>;
  openSettings: () => void;
  close: () => void;
  flushSessionDraft?: (sessionId: string) => Promise<boolean>;
  sessionRemoved?: (sessionId: string) => Promise<boolean>;
  sessionChanged?: (sessionId: string) => Promise<void>;
}) => JSX.Element;

export function RoomView(props: {
  host: Host;
  input: RoomWorkspaceInput<JSX.Element>;
  renderAgentSide?: RoomSidePaneFactory;
}) {
  const input = props.input;
  const selected = input.sessionId;
  const sideAgentId = signal<string | null>(null);
  let sideHandle: RoomSidePaneHandle | null = null;

  const setSideAgent = async (next: string | null, expectedCurrent?: string): Promise<boolean> => {
    const current = sideAgentId();
    if (expectedCurrent !== undefined && current !== expectedCurrent) return true;
    if (next === current) return true;
    if (current !== null && sideHandle) {
      try {
        if (!(await sideHandle.leave())) return false;
      } catch {
        return false;
      }
    }
    if (expectedCurrent !== undefined && sideAgentId() !== expectedCurrent) return true;
    if (sideAgentId() !== current) return false;
    if (next === null) sideHandle = null;
    sideAgentId.set(next);
    return true;
  };

  const resources = createResources(props.host, {
    sessions: () => [
      ...(selected() === null ? [] : [selected()!]),
      ...(sideAgentId() === null ? [] : [sideAgentId()!]),
    ],
    blocked: () => input.blocked() || !input.visible(),
    directory: () => rooms.directory(),
    report: (reason) => rooms.report(reason),
  });
  const navigationFits = () => canDockBrowser(resources.shown());
  const navigationDocked = () => input.sidebarExpanded() && navigationFits();
  const floatingNavigation = signal(false);
  const sidebarHover = createSidebarHover(
    () =>
      !navigationDocked() &&
      !floatingNavigation() &&
      input.active() &&
      input.visible() &&
      !input.blocked(),
  );
  const closeNavigation = () => {
    floatingNavigation.set(false);
    if (isCompactViewport()) input.setSidebarExpanded(false);
  };
  const toggleNavigation = (options?: { suppressHover?: boolean }) => {
    if (input.blocked() || !input.active() || !input.visible()) return;
    if (navigationFits() || isCompactViewport()) {
      if (input.sidebarExpanded()) {
        if (options?.suppressHover) sidebarHover.suppressUntilExit();
        input.setSidebarExpanded(false);
      } else {
        sidebarHover.close();
        input.setSidebarExpanded(true);
      }
    } else {
      sidebarHover.close();
      floatingNavigation.set(!floatingNavigation());
    }
  };
  const previewDocked = () => resources.shown() && canDockPreview();
  const canOpenSideAgent = () =>
    Boolean(props.renderAgentSide) &&
    platform.idiom !== 'terminal' &&
    sidePaneRoom(navigationDocked(), previewDocked()) > 0;

  effect(() => {
    if (navigationFits() || !input.active() || !input.visible()) closeNavigation();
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

  const rooms = createRoomWorkspace({
    host: props.host,
    directory: input.directory,
    selected,
    selectRoom: input.selectRoom,
    agentSession: input.agentSessionId,
    active: input.active,
    visible: input.visible,
    browser: () => ({
      navigationDocked: navigationDocked(),
      previewDocked: previewDocked(),
      expanded: navigationDocked(),
      hidden: !input.visible() || floatingNavigation(),
      toggle: toggleNavigation,
      sidebarHover: sidebarHover.hover,
    }),
    closeNavigation,
    inspecting: () => sideAgentId(),
    openAgent: openAgentFromRoom,
    openSettings: input.openSettings,
    openLink: resources.openLink,
  });
  input.attach({
    title: rooms.title,
    open: rooms.open,
    sidebar: {
      shown: () => navigationDocked() || floatingNavigation(),
      toggle: toggleNavigation,
      hover: sidebarHover.hover,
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
    },
    agentPane: () => ({
      sessionId: sideAgentId,
      handle: () => sideHandle,
      close: (expected) => setSideAgent(null, expected),
    }),
  });

  const sidePanes = () => {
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
  };

  const closePreview = () => {
    const sessionId = resources.sessionId();
    if (sessionId) resources.close({ sessionId, instance: resources.instance() });
  };
  const previewDialog = createPreviewDialog({
    shown: resources.shown,
    suppressed: () => !input.visible() || resources.imageViewer() !== null,
    focused: () => {
      const root = resources.root();
      return root !== undefined && keymap.focusedWithin(root);
    },
    close: closePreview,
  });
  return (
    <HostProvider value={props.host}>
      <Workbench
        expanded={input.sidebarExpanded}
        closeDrawer={closeNavigation}
        sidebarHover={sidebarHover}
        previewShown={resources.shown}
        previewDialog={previewDialog}
        closePreview={closePreview}
        sides={sidePanes}
        navigation={(temporary) =>
          rooms.navigation(
            input.modeSwitch(),
            temporary ? toggleNavigation : undefined,
            sidebarHover.suppressUntilExit,
          )
        }
        preview={(docked) => (
          <Each
            of={resources.shown() && resources.sessionId() ? [resources.instance()] : []}
            key={(id) => id}
          >
            {() => <ResourcePane resources={resources} docked={docked} />}
          </Each>
        )}
      >
        {rooms.content()}
      </Workbench>
      <If
        when={input.visible() && !navigationFits() && !isCompactViewport() && floatingNavigation()}
      >
        <WindowDialog
          animation="none"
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
                }}
                commands={() => {}}
              />
            </View>
            {rooms.navigation(input.modeSwitch())}
          </View>
        </WindowDialog>
      </If>
      <Each of={resources.imageViewer() ? [resources.imageViewer()!] : []} key={(viewer) => viewer}>
        {(viewer) => <ImageViewer images={[viewer().image]} close={viewer().close} />}
      </Each>
    </HostProvider>
  );
}
