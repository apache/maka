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

import { cleanup, effect, inputAction, keymap, platform, signal, type JSX } from 'nsh';
import type {
  UiActivation,
  UiCommandContext,
  UiContext,
  UiEmbeddedViewProps,
  UiHost,
  UiToolProps,
} from '../../../../packages/plugin-sdk/src/workbench.js';
import {
  workspaceViewContract,
  type WorkspaceViewHandle,
  type WorkspaceViewInput,
} from '../../../../packages/plugin-sdk/src/workspace-view.js';
import { createHost, HostProvider } from '../../../../products/maka/workbench/app/host';
import { ImageViewer } from '../../../../products/maka/workbench/app/ImageViewer';
import { SearchCapture } from './SearchCapture';
import {
  bindStageShortcuts,
  ResourcePane,
  StageOverlays,
} from '../../../../products/maka/workbench/app/stage/ResourcePane';
import { canShowWorkspaceChangesCommand } from '../../../../products/maka/workbench/app/stage/launchpadCore';
import { sidebarPreferences } from '../../../../products/maka/workbench/app/sidebarPreferences';
import { createResources } from '../../../../products/maka/workbench/app/stage/resources';

export function activate(context: UiContext<UiHost, JSX.Element>): UiActivation<JSX.Element> {
  const host = createHost(context.application);
  const input = signal<WorkspaceViewInput | null>(null);
  const resources = createResources(host, {
    runtime: context.runtime,
    stagePanel: () => input()?.stagePanel,
    sessions: () => input()?.sessions() ?? [],
    onToggle: (open) => {
      if (platform.idiom !== 'terminal' && !input()?.stagePanel)
        void sidebarPreferences.stage.set({ open });
    },
    blocked: () => input()?.blocked() ?? true,
    directory: (id) => input()?.directory(id),
    bakaSession: () => input()?.bakaSession?.() ?? null,
    hideWorkspaceTools: (id) => input()?.hideWorkspaceTools?.(id) ?? false,
    canPrompt: () => input()?.prompt !== undefined,
    selectionAskMode: (id) => input()?.selectionAskMode?.(id) ?? 'draft',
    prompt: (sessionId, action) => input()?.prompt?.(sessionId, action) ?? false,
    report: (reason) => input()?.report(reason),
  });
  bindStageShortcuts(context.runtime, resources, {
    active: () => !(input()?.blocked() ?? true),
    run(action) {
      const panel = input()?.stagePanel;
      if (panel) panel.run(action);
      else action();
    },
    sessionId: () =>
      resources.shown()
        ? resources.sessionId()
        : (resources.sessionId() ?? input()?.sessions()[0] ?? null),
  });
  const handle: WorkspaceViewHandle = {
    shown: resources.shown,
    filesOpen: resources.filesOpen,
    fullscreen: resources.fullscreen,
    stageSessionId: resources.sessionId,
    selectionConversation: resources.selectionConversation,
    confirmLeaveSession: resources.confirmLeaveSession,
    editingSelection() {
      const tab = resources.activeTab();
      return tab?.kind === 'file' && !!tab.model.selectionQuestion?.editing();
    },
    setFullscreen: resources.setFullscreen,
    hide: resources.hide,
    close: resources.closePreview,
    focused: resources.focused,
    modalSuppressed: () => resources.imageViewer() !== null || resources.overlays().length > 0,
    activeContext: resources.activeStageContext,
    openFiles: resources.openFiles,
    toggleFiles: resources.toggleFiles,
    openChanges: resources.openChanges,
    toggleStage: resources.toggleStage,
    openLaunchpad: resources.openLaunchpad,
    openPullRequest: resources.openPullRequest,
    activeWorktree: resources.activeWorktree,
    selectWorktree: resources.selectWorktree,
    sources: resources.sources,
    openImage: resources.openImage,
    openAttachment: resources.openAttachment,
    openAgentTerminal: resources.openAgentTerminal,
    openFile: resources.openFileSourceRef,
    openDiff: resources.openDiffSourceRef,
    openOverlay: resources.openOverlay as WorkspaceViewHandle['openOverlay'],
    openLink: resources.openLink,
    attachOpener: resources.attachOpener,
  };
  const renderStage = () => (
    <HostProvider value={host}>
      <ResourcePane
        compact={!!input()?.stagePanel}
        hidden={input()?.stagePanel?.hidden()}
        resources={resources}
        docked={input()?.docked ?? true}
        sidebarDocked={input()?.sidebarDocked}
        fileDropTarget={(sessionId) => input()?.fileDropTarget?.(sessionId) ?? null}
      />
    </HostProvider>
  );
  return {
    exports: {
      workspace: {
        kind: 'view',
        contract: workspaceViewContract.id,
        render(props: UiEmbeddedViewProps<WorkspaceViewInput, JSX.Element>) {
          const next = props.input;
          input.set(next);
          next.attach(handle);
          if (next.surface === 'pane')
            return (
              <HostProvider value={host}>
                <Each of={resources.scope() ? [resources.scope()!] : []} key={(scope) => scope}>
                  {() => (
                    <ResourcePane
                      resources={resources}
                      compact={!!next.stagePanel}
                      hidden={next.stagePanel?.hidden()}
                      docked={next.docked}
                      sidebarDocked={next.sidebarDocked}
                      fileDropTarget={next.fileDropTarget}
                    />
                  )}
                </Each>
              </HostProvider>
            );
          return (
            <HostProvider value={host}>
              <Each
                of={resources.imageViewer() ? [resources.imageViewer()!] : []}
                key={(viewer) => viewer}
              >
                {(viewer) => {
                  const current = viewer();
                  return (
                    <ImageViewer
                      images={current.gallery ? current.gallery.images : [current.image]}
                      selection={current.selection}
                      close={inputAction(current.close, {
                        sessionId: current.tab.sessionId,
                        instance: current.tab.instance,
                        uri: current.image.uri,
                      })}
                    />
                  );
                }}
              </Each>
              <StageOverlays resources={resources} />
            </HostProvider>
          );
        },
      },
      terminals: { kind: 'stage', render: renderStage },
      'agent-terminals': { kind: 'stage', render: renderStage },
      changes: { kind: 'stage', render: renderStage },
      files: { kind: 'stage', render: renderStage },
      'show-changes': {
        kind: 'command',
        enabled(cmdCtx: UiCommandContext) {
          const sid = cmdCtx.sessionId ?? resources.sessionId();
          return canShowWorkspaceChangesCommand(
            sid,
            input()?.sessions() ?? [],
            resources.hideWorkspaceTools,
          );
        },
        run(cmdCtx: UiCommandContext) {
          const sid = cmdCtx.sessionId ?? resources.sessionId();
          if (
            sid &&
            canShowWorkspaceChangesCommand(
              sid,
              input()?.sessions() ?? [],
              resources.hideWorkspaceTools,
            )
          ) {
            resources.openChanges({ sessionId: sid });
          }
        },
      },
      glob: {
        kind: 'tool_renderer',
        render: (props: UiToolProps) => (
          <HostProvider value={host}>
            <SearchCapture {...props} matches="files" />
          </HostProvider>
        ),
      },
      grep: {
        kind: 'tool_renderer',
        render: (props: UiToolProps) => (
          <HostProvider value={host}>
            <SearchCapture {...props} matches="matches" />
          </HostProvider>
        ),
      },
    },
  };
}
