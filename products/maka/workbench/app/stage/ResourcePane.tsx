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
  inputAction,
  keymap,
  Scroll,
  signal,
  Text,
  View,
  type ViewRef,
} from 'nsh';
import { ChangesStudio } from '../ChangesStudio';
import { hasOpenModalSurface } from '../ModalDialog';
import { inlineTitleBar, PANEL_HEADER_HEIGHT, windowDrag } from '../chrome';
import { CurrentDiff } from '../CurrentDiff';
import { CurrentFile } from '../CurrentFile';
import { createReorderSession, DragGhostOverlay } from '../dragDrop';
import { RegionEmptyError } from '../Feedback';
import { useHost } from '../host';
import { Icon } from '../Icon';
import { errorText, renderText } from '../text';
import { toast } from '../toastStore';
import type { ImagePreview } from '../ImageThumbnail';
import { PreviewImageCanvas, ImageViewerButton, type OpenImageViewer } from '../ImageViewer';
import { MediaViewer } from '../viewers/MediaViewer';
import { tr } from '../locale';
import { PullRequestTab } from '../PullRequestTab';
import { ReviewBatchBar, SymbolLocationsDrawer } from '../ReviewComposer';
import { basenameLabel } from '../reviewState';
import { StageLaunchpad } from '../StageLaunchpad';
import { Terminal } from '../Terminal';
import { AgentTerminals, PersonalTerminals } from '../Terminals';
import {
  Button,
  bodyTextStyle,
  C,
  captionTextStyle,
  controlDisabledStyle,
  controlHoverStyle,
  controlStyle,
  layered,
  PILL,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  shortcut,
  stateLayer,
  textTooltip,
  fontWeights,
} from '../ui';
import { WorkspaceFiles } from '../WorkspaceFiles';
import type { WorkspaceFileTarget } from '../workspaceFileState';
import type { Resources, StageSectionTab } from './resources';

/** Bind Stage plugin shortcuts once for any host surface (Conversations or Rooms). */
export function bindStageShortcuts(
  runtime:
    | {
        stages(): readonly import('../../../../../packages/plugin-sdk/src/index.js').UiContributionRef[];
      }
    | undefined,
  resources: Pick<Resources, 'openPluginStage'>,
  options?: { active?: () => boolean; sessionId?: () => string | null },
) {
  effect(() => {
    if (!runtime) return;
    const bindings: (() => void)[] = [];
    for (const item of runtime.stages()) {
      if (item.declaration.kind === 'stage' && item.declaration.shortcut) {
        bindings.push(
          keymap.bind(item.declaration.shortcut, () => {
            if (options?.active && !options.active()) return;
            const sid = options?.sessionId ? options.sessionId() : undefined;
            if (options?.sessionId && !sid) return;
            resources.openPluginStage(item, sid ? { sessionId: sid } : undefined);
          }),
        );
      }
    }
    cleanup(() => {
      for (const unbind of bindings) unbind();
    });
  });
}

export function StageOverlays(props: { resources: Resources; visible?(): boolean }) {
  const entries = () => {
    const all = props.resources.overlays();
    return props.visible?.() === false ? all.filter((entry) => entry.leave) : all;
  };
  return (
    <Each of={entries()} key={(entry) => entry.id}>
      {(entry) => entry().render()}
    </Each>
  );
}

export function ResourcePane(props: { resources: Resources; docked: boolean }) {
  const resources = props.resources;
  const sessionId = resources.sessionId();
  const paneScope =
    sessionId !== null ? ({ kind: 'session', sessionId } as const) : ({ kind: 'root' } as const);
  const agent = () => resources.terminalSection() === 'agent-terminals';
  const personal = () => resources.terminalSection() === 'terminals';
  const terminal = () => resources.activeTerminal();
  const inTerminalSurface = () => resources.terminalSection() !== null;

  const showTerminals = (kind: 'terminals' | 'agent-terminals') =>
    inputAction(resources.inventory, {
      sessionId: closeTarget.sessionId,
      kind,
    });

  const nonTerminalTabs = () => resources.tabs().filter((tab) => tab.kind !== 'terminal');
  const closeTarget = {
    sessionId,
    instance: resources.instance(),
  };
  const symbolBatch = () =>
    sessionId !== null ? resources.reviewStore.symbolBatch(sessionId) : null;

  let firstControl: ViewRef | undefined;
  const focused = signal(false);
  cleanup(() => {
    resources.setFocused(false);
  });
  effect(() => {
    if (!focused() || hasOpenModalSurface()) return;
    cleanup(
      keymap.bind(
        'escape',
        () => {
          if (sessionId !== null && resources.reviewStore.symbolBatch(sessionId) !== null) {
            resources.reviewStore.setSymbolBatch(sessionId, null);
            return;
          }
          if (props.docked && resources.fullscreen()) {
            resources.setFullscreen(false);
            return;
          }
          resources.close(closeTarget);
        },
        { when: 'notEditing' },
      ),
    );
    cleanup(keymap.bind('mod+[', () => resources.goBack()));
    cleanup(keymap.bind('mod+]', () => resources.goForward()));
  });

  effect(() => {
    if (resources.focusRequest() && firstControl) {
      resources.focusHandled();
      if (props.docked) firstControl.focus();
    }
  });

  const sectionMeta = (
    section: StageSectionTab,
  ): { icon: Parameters<typeof Icon>[0]['name']; label: string; a11y: string } => {
    switch (section) {
      case 'launchpad':
        return { icon: 'globe', label: tr('New tab'), a11y: tr('New tab') };
      case 'changes':
        return { icon: 'diff', label: tr('Changes'), a11y: tr('Review workspace changes') };
      case 'files':
        return { icon: 'folder', label: tr('Files'), a11y: tr('Browse files') };
      case 'terminals':
        return {
          icon: 'terminal',
          label: terminal()?.entry().result.cmd
            ? basenameLabel(terminal()!.entry().result.cmd)
            : tr('Terminal'),
          a11y: tr('Terminal'),
        };
    }
  };

  const isSectionSelected = (section: StageSectionTab): boolean => {
    if (section === 'terminals') return inTerminalSurface();
    return resources.active() === section;
  };

  const resolveStageIcon = (name?: string | null): Parameters<typeof Icon>[0]['name'] => {
    switch (name) {
      case 'note':
      case 'book':
      case 'file':
      case 'folder':
      case 'diff':
      case 'terminal':
      case 'code':
      case 'markdown':
      case 'image':
      case 'globe':
      case 'app':
      case 'pullRequest':
      case 'search':
      case 'edit':
        return name;
      default:
        return 'app';
    }
  };

  const tabDisplayTitle = (tab: ReturnType<typeof nonTerminalTabs>[number]): string => {
    if (tab.kind === 'stage') {
      const meta = tab.meta();
      return meta.title + (meta.dirty ? ' •' : '');
    }
    if (tab.kind === 'pr' || tab.kind === 'image' || tab.kind === 'media') return tab.title;
    if (tab.kind === 'diff') return basenameLabel(tab.model.target.title);
    return basenameLabel(tab.title) + (tab.kind === 'file' && tab.model.dirty() ? ' •' : '');
  };

  const tabIcon = (
    tab: ReturnType<typeof nonTerminalTabs>[number],
  ): Parameters<typeof Icon>[0]['name'] => {
    if (tab.kind === 'stage') {
      const icon =
        tab.meta().icon ??
        (tab.contribution.declaration.kind === 'stage' ? tab.contribution.declaration.icon : null);
      return resolveStageIcon(icon);
    }
    if (tab.kind === 'pr') return 'pullRequest';
    if (tab.kind === 'image') return 'image';
    if (tab.kind === 'media') return tab.media.mimeType.startsWith('video/') ? 'video' : 'audio';
    if (tab.kind === 'diff') return 'diff';
    return 'file';
  };

  const paddingRight = () => (props.docked ? 8 : 0);

  const inChangesOrPr = () => {
    if (resources.active() === 'changes') return true;
    const t = resources.activeTab();
    return t?.kind === 'pr';
  };

  const sectionReorder = createReorderSession<StageSectionTab>({
    axis: 'horizontal',
    getOrder: () => resources.openSections(),
    onCommit: (section, targetIndex) =>
      resources.reorderSection({ sessionId, section, targetIndex }),
  });

  const tabReorder = createReorderSession<string>({
    axis: 'horizontal',
    getOrder: () => nonTerminalTabs().map((t) => String(t.instance)),
    onCommit: (id, targetIndex) =>
      resources.reorderTab({ sessionId, instance: Number(id), targetIndex }),
  });

  return (
    <View
      ref={(node) => {
        resources.attach(node);
      }}
      onFocusIn={() => {
        focused.set(true);
        resources.setFocused(true);
      }}
      onFocusOut={() => {
        focused.set(false);
        resources.setFocused(false);
      }}
      style={{
        flex: 1,
        minHeight: 0,
        backgroundColor: C.panel,
      }}
    >
      {/* Unified Browser-Style Stage Tab Bar (36pt high; aligned with conversation header) */}
      <View
        desktop={props.docked && inlineTitleBar ? windowDrag : undefined}
        style={{
          height: PANEL_HEADER_HEIGHT,
          paddingLeft: 8,
          paddingRight: paddingRight(),
          borderBottomWidth: 1,
          borderBottomColor: C.lineSoft,
          flexDirection: 'row',
          alignItems: 'center',
          flexShrink: 0,
          gap: 4,
        }}
      >
        <If when={resources.canGoBack() || resources.canGoForward()}>
          <Button
            accessibilityLabel={tr('Go back')}
            tooltip={textTooltip(() => tr('Go back'), 'bottom')}
            disabled={!resources.canGoBack()}
            onPress={resources.goBack}
            style={{
              ...controlStyle(),
              width: 28,
              minHeight: 28,
              height: 28,
              paddingHorizontal: 0,
              paddingVertical: 0,
              alignItems: 'center',
            }}
            focusStyle={quietFocusStyle()}
            disabledStyle={controlDisabledStyle}
          >
            <Icon name="back" size={14} color={C.secondary} />
          </Button>
          <Button
            accessibilityLabel={tr('Go forward')}
            tooltip={textTooltip(() => tr('Go forward'), 'bottom')}
            disabled={!resources.canGoForward()}
            onPress={resources.goForward}
            style={{
              ...controlStyle(),
              width: 28,
              minHeight: 28,
              height: 28,
              paddingHorizontal: 0,
              paddingVertical: 0,
              alignItems: 'center',
            }}
            focusStyle={quietFocusStyle()}
            disabledStyle={controlDisabledStyle}
          >
            <Icon name="right" size={14} color={C.secondary} />
          </Button>
        </If>

        <DragGhostOverlay
          active={() => {
            const sec = sectionReorder.state();
            if (sec) {
              return { label: sec.label, point: sec.point, icon: sectionReorder.icon() };
            }
            const tab = tabReorder.state();
            if (tab) {
              return { label: tab.label, point: tab.point, icon: tabReorder.icon() };
            }
            return null;
          }}
        />
        <Scroll
          horizontal
          focusable={false}
          onScroll={() => {
            sectionReorder.invalidate();
            tabReorder.invalidate();
          }}
          style={{ flex: 1, minWidth: 0 }}
        >
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 4,
              paddingVertical: 3,
              paddingHorizontal: 2,
            }}
          >
            {/* Section Stage Tabs */}
            <If when={resources.openSections().length > 0}>
              <View
                ref={sectionReorder.setTrackRef}
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 4,
                  position: 'relative',
                }}
              >
                <Each of={resources.openSections()} key={(sec) => sec}>
                  {(sec, idx) => {
                    const selected = () => isSectionSelected(sec());
                    const meta = () => sectionMeta(sec());
                    const dragging = () => sectionReorder.state()?.id === sec();
                    const dragHandlers = sectionReorder.draggableProps(
                      () => sec(),
                      () => ({
                        label: meta().label,
                        icon: meta().icon,
                        disabled: resources.openSections().length <= 1,
                      }),
                    );
                    return (
                      <View
                        ref={sectionReorder.registerSlot(sec())}
                        style={{
                          height: 26,
                          flexDirection: 'row',
                          alignItems: 'center',
                          borderRadius: radius(8),
                          backgroundColor: selected() ? layered(C.card, 'selected') : C.card,
                          opacity: dragging() ? 0.35 : 1,
                        }}
                      >
                        <View
                          {...dragHandlers}
                          style={{ flexDirection: 'row', alignItems: 'center' }}
                        >
                          <Button
                            ref={
                              idx() === 0
                                ? (node) => {
                                    firstControl = node;
                                    if (resources.focusRequest()) {
                                      resources.focusHandled();
                                      if (props.docked) node.focus();
                                    }
                                  }
                                : undefined
                            }
                            selected={selected()}
                            accessibilityLabel={meta().a11y}
                            onPress={inputAction(resources.inventory, {
                              sessionId,
                              kind: sec(),
                            })}
                            style={{
                              minHeight: 26,
                              height: 26,
                              paddingLeft: 8,
                              paddingRight: 4,
                              borderRadius: radius(8),
                              flexDirection: 'row',
                              alignItems: 'center',
                              justifyContent: 'flex-start',
                              gap: 6,
                              maxWidth: 176,
                              cursor:
                                resources.openSections().length > 1
                                  ? dragging()
                                    ? 'grabbing'
                                    : 'grab'
                                  : 'pointer',
                            }}
                            hoverStyle={{ opacity: 0.9 }}
                            activeStyle={{ opacity: 0.78 }}
                            focusStyle={{ backgroundColor: C.pressed }}
                          >
                            <Icon
                              name={meta().icon}
                              size={13}
                              color={selected() ? C.text : C.secondary}
                            />
                            <Text
                              style={[
                                {
                                  ...captionTextStyle,
                                  color: selected() ? C.text : C.secondary,
                                  fontWeight: selected() ? fontWeights.medium : undefined,
                                  flexShrink: 1,
                                  minWidth: 0,
                                },
                                { numberOfLines: 1 },
                              ]}
                            >
                              {meta().label}
                            </Text>
                          </Button>
                        </View>
                        <Button
                          accessibilityLabel={tr('Close {name}', { name: meta().label })}
                          onPress={inputAction(resources.closeSection, {
                            sessionId,
                            section: sec(),
                          })}
                          style={{
                            width: 22,
                            height: 22,
                            marginRight: 2,
                            borderRadius: radius(4),
                            alignItems: 'center',
                            justifyContent: 'center',
                          }}
                          focusStyle={quietFocusStyle()}
                        >
                          <Icon name="close" size={12} color={C.muted} />
                        </Button>
                      </View>
                    );
                  }}
                </Each>
                <If when={sectionReorder.state()?.insideTrack}>
                  <View
                    style={[
                      {
                        position: 'absolute',
                        top: 2,
                        bottom: 2,
                        left: sectionReorder.state()?.indicatorOffset ?? 0,
                        width: 2,
                        borderRadius: 1,
                        backgroundColor: C.accent,
                      },
                      { pointerEvents: 'none' },
                    ]}
                  />
                </If>
              </View>
            </If>

            {/* File / PR / Diff / Image / Notes Stage Tabs */}
            <If when={nonTerminalTabs().length > 0}>
              <View
                ref={tabReorder.setTrackRef}
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 4,
                  position: 'relative',
                }}
              >
                <Each of={nonTerminalTabs()} key={(tab) => tab.instance}>
                  {(tab, idx) => {
                    const selected = () => resources.active() === tab().instance;
                    const shortTitle = () => tabDisplayTitle(tab());
                    const tabId = () => String(tab().instance);
                    const dragging = () => tabReorder.state()?.id === tabId();
                    const dragHandlers = tabReorder.draggableProps(tabId, () => ({
                      label: shortTitle(),
                      icon: tabIcon(tab()),
                      disabled: nonTerminalTabs().length <= 1,
                    }));
                    return (
                      <View
                        ref={tabReorder.registerSlot(tabId())}
                        style={{
                          height: 26,
                          flexDirection: 'row',
                          alignItems: 'center',
                          borderRadius: radius(8),
                          backgroundColor: selected() ? layered(C.card, 'selected') : C.card,
                          opacity: dragging() ? 0.35 : 1,
                        }}
                      >
                        <View
                          {...dragHandlers}
                          style={{ flexDirection: 'row', alignItems: 'center' }}
                        >
                          <Button
                            ref={
                              resources.openSections().length === 0 && idx() === 0
                                ? (node) => {
                                    firstControl = node;
                                    if (resources.focusRequest()) {
                                      resources.focusHandled();
                                      if (props.docked) node.focus();
                                    }
                                  }
                                : undefined
                            }
                            selected={selected()}
                            onPress={inputAction(resources.select, {
                              sessionId: tab().sessionId,
                              instance: tab().instance,
                            })}
                            accessibilityLabel={tr('Preview {name}', {
                              name: tab().title,
                            })}
                            tooltip={textTooltip(() => tab().title, 'bottom')}
                            style={{
                              minHeight: 26,
                              height: 26,
                              paddingLeft: 8,
                              paddingRight: 4,
                              borderRadius: radius(8),
                              flexDirection: 'row',
                              alignItems: 'center',
                              justifyContent: 'flex-start',
                              gap: 6,
                              maxWidth: 192,
                              cursor:
                                nonTerminalTabs().length > 1
                                  ? dragging()
                                    ? 'grabbing'
                                    : 'grab'
                                  : 'pointer',
                            }}
                            hoverStyle={{ opacity: 0.9 }}
                            activeStyle={{ opacity: 0.78 }}
                            focusStyle={{ backgroundColor: C.pressed }}
                          >
                            <Icon
                              name={tabIcon(tab())}
                              size={13}
                              color={
                                tab().kind === 'pr'
                                  ? C.accentText
                                  : selected()
                                    ? C.text
                                    : C.secondary
                              }
                            />
                            <Text
                              style={[
                                {
                                  ...captionTextStyle,
                                  color: selected() ? C.text : C.secondary,
                                  fontWeight: selected() ? fontWeights.medium : undefined,
                                  flexShrink: 1,
                                  minWidth: 0,
                                },
                                { numberOfLines: 1 },
                              ]}
                            >
                              {shortTitle()}
                            </Text>
                          </Button>
                        </View>
                        <Button
                          onPress={inputAction(resources.closeTab, {
                            sessionId: tab().sessionId,
                            instance: tab().instance,
                          })}
                          accessibilityLabel={tr('Close {name}', {
                            name: tab().title,
                          })}
                          tooltip={textTooltip(
                            () => tr('Close {name}', { name: tab().title }),
                            'bottom',
                          )}
                          style={{
                            width: 22,
                            height: 22,
                            marginRight: 2,
                            borderRadius: radius(4),
                            alignItems: 'center',
                            justifyContent: 'center',
                          }}
                          focusStyle={quietFocusStyle()}
                        >
                          <Icon name="close" size={12} color={C.muted} />
                        </Button>
                      </View>
                    );
                  }}
                </Each>
                <If when={tabReorder.state()?.insideTrack}>
                  <View
                    style={[
                      {
                        position: 'absolute',
                        top: 2,
                        bottom: 2,
                        left: tabReorder.state()?.indicatorOffset ?? 0,
                        width: 2,
                        borderRadius: 1,
                        backgroundColor: C.accent,
                      },
                      { pointerEvents: 'none' },
                    ]}
                  />
                </If>
              </View>
            </If>

            {/* + New Tab Button right after the last tab */}
            <Button
              accessibilityLabel={tr('New tab')}
              tooltip={textTooltip(() => tr('New tab'), 'bottom')}
              onPress={inputAction(resources.openLaunchpad, { sessionId })}
              style={{
                width: 28,
                height: 28,
                borderRadius: radius(8),
                alignItems: 'center',
                justifyContent: 'center',
              }}
              hoverStyle={quietHoverStyle()}
              activeStyle={quietActiveStyle()}
              focusStyle={quietFocusStyle()}
            >
              <Icon name="plus" size={14} color={C.muted} />
            </Button>
          </View>
        </Scroll>

        {/* Right Stage Controls: Fullscreen / Exit Fullscreen + Close */}
        <If
          when={props.docked && resources.fullscreen()}
          else={
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2, flexShrink: 0 }}>
              <If when={props.docked}>
                <Button
                  accessibilityLabel={tr('Enter fullscreen')}
                  tooltip={textTooltip(
                    () => shortcut(tr('Enter fullscreen'), 'shift+mod+f'),
                    'bottom',
                  )}
                  onPress={() => resources.setFullscreen(true)}
                  style={{
                    width: 28,
                    height: 28,
                    borderRadius: radius(8),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                  hoverStyle={quietHoverStyle()}
                  activeStyle={quietActiveStyle()}
                  focusStyle={quietFocusStyle()}
                >
                  <Icon name="expand" size={14} color={C.muted} />
                </Button>
              </If>
              <Button
                accessibilityLabel={tr('Close workspace preview')}
                onPress={inputAction(resources.close, closeTarget)}
                tooltip={textTooltip(() => tr('Close workspace preview · Esc'), 'bottom')}
                style={{
                  width: 28,
                  height: 28,
                  borderRadius: radius(8),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
                hoverStyle={quietHoverStyle()}
                activeStyle={quietActiveStyle()}
                focusStyle={quietFocusStyle()}
              >
                <Icon name="close" size={14} color={C.muted} />
              </Button>
            </View>
          }
        >
          <Button
            accessibilityLabel={tr('Exit fullscreen')}
            tooltip={textTooltip(() => shortcut(tr('Exit fullscreen'), 'shift+mod+f'), 'bottom')}
            onPress={() => resources.setFullscreen(false)}
            style={{
              height: 28,
              paddingHorizontal: 8,
              borderRadius: radius(PILL),
              backgroundColor: C.card,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              flexShrink: 0,
            }}
            hoverStyle={{ backgroundColor: layered(C.card, 'hover') }}
            activeStyle={{ backgroundColor: layered(C.card, 'press') }}
            focusStyle={quietFocusStyle()}
          >
            <Icon name="minimize" size={13} color={C.secondary} />
            <Text style={{ ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium }}>
              {tr('Exit fullscreen')}
            </Text>
          </Button>
        </If>
      </View>

      {/* New Tab Launchpad */}
      <If when={resources.active() === 'launchpad'}>
        <StageLaunchpad
          sessionId={sessionId}
          reviewStore={resources.reviewStore}
          openTerminals={showTerminals('terminals')}
          openAgentTerminals={showTerminals('agent-terminals')}
          openChanges={(wt) => {
            if (sessionId !== null) resources.openChanges({ sessionId, worktreePath: wt });
          }}
          openFiles={() => {
            if (sessionId !== null) resources.openFiles({ sessionId });
          }}
          openFile={(target) => resources.openFile(target)}
          openPullRequest={(target) => {
            if (sessionId !== null) resources.openPullRequest({ sessionId, ...target });
          }}
          runtime={resources.runtime}
          directory={resources.directory}
          openPluginStage={(contribution, stageOpts) =>
            resources.openPluginStageInScope(contribution, paneScope, {
              ...(sessionId !== null ? { sessionId } : {}),
              ...(stageOpts?.freshTab
                ? {
                    tabKey: `${contribution.id}:${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
                  }
                : {}),
            })
          }
          openStageRoute={(route) => resources.openStageRouteInScope(route, paneScope)}
        />
      </If>

      {/* Unified Multi-File Changes Studio */}
      <If when={sessionId !== null && resources.active() === 'changes'}>
        <ChangesStudio
          sessionId={sessionId!}
          reviewStore={resources.reviewStore}
          canPrompt={resources.canPrompt}
          deliverPrompt={(text, mode) => resources.deliverPrompt(sessionId!, text, mode)}
          openFile={(target) => resources.openFile(target)}
        />
      </If>

      {/* Workspace Files Browser */}
      <If when={resources.active() === 'files'}>
        <View style={{ flex: 1, minHeight: 0, padding: 8 }}>
          <WorkspaceFiles model={resources.files} />
        </View>
      </If>

      {/* Terminal Surface (Personal & Agent Terminals with Sub-Header Switcher) */}
      <If when={inTerminalSurface()}>
        <View
          style={{
            height: 36,
            paddingHorizontal: 12,
            borderBottomWidth: 1,
            borderBottomColor: C.lineSoft,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 4,
            flexShrink: 0,
          }}
        >
          <Button
            accessibilityLabel={tr('Show conversation terminals')}
            selected={personal()}
            onPress={showTerminals('terminals')}
            style={{
              height: 28,
              paddingHorizontal: 8,
              borderRadius: radius(8),
              backgroundColor: personal() ? stateLayer('selected') : 'transparent',
              justifyContent: 'center',
            }}
            focusStyle={quietFocusStyle()}
          >
            <Text
              style={{
                ...captionTextStyle,
                color: personal() ? C.text : C.secondary,
                fontWeight: personal() ? fontWeights.medium : undefined,
              }}
            >
              {tr('Terminal')}
            </Text>
          </Button>

          <Button
            accessibilityLabel={tr('Agent terminals')}
            selected={agent()}
            onPress={showTerminals('agent-terminals')}
            style={{
              height: 28,
              paddingHorizontal: 8,
              borderRadius: radius(8),
              backgroundColor: agent() ? stateLayer('selected') : 'transparent',
              flexDirection: 'row',
              alignItems: 'center',
              gap: 4,
            }}
            focusStyle={quietFocusStyle()}
          >
            <Icon name="bot" size={14} color={agent() ? C.text : C.secondary} />
            <Text
              style={{
                ...captionTextStyle,
                color: agent() ? C.text : C.secondary,
                fontWeight: agent() ? fontWeights.medium : undefined,
              }}
            >
              Agent
            </Text>
            <If when={resources.runningAgentTerminals().length > 0}>
              <Text
                accessibilityLabel={tr('{count} running commands', {
                  count: resources.runningAgentTerminals().length,
                })}
                style={{
                  ...captionTextStyle,
                  color: C.accentText,
                  fontWeight: fontWeights.medium,
                }}
              >
                {resources.runningAgentTerminals().length}
              </Text>
            </If>
          </Button>
        </View>
      </If>

      <If when={personal()}>
        <View style={{ flex: 1, minHeight: 0, padding: 8 }}>
          <PersonalTerminals
            model={resources.terminals}
            entries={resources.personalTerminals()}
            selected={terminal()?.target.ref}
            cwd={resources.directory()}
            open={resources.showTerminal}
          />
        </View>
      </If>
      <If when={agent() && !terminal()}>
        <View style={{ flex: 1, minHeight: 0, padding: 8 }}>
          <AgentTerminals
            model={resources.terminals}
            running={resources.runningAgentTerminals()}
            finished={resources.finishedAgentTerminals()}
            open={resources.showTerminal}
          />
        </View>
      </If>

      {/* Active Tab Content: PR / File / Single Diff / Terminal / Image */}
      <Each of={resources.activeTab() ? [resources.activeTab()!] : []} key={(tab) => tab.instance}>
        {(tab) => {
          const current = tab();
          if (current.kind === 'stage') {
            const rt = resources.runtime;
            if (!rt) return null;
            const tabSessionId = current.sessionId;
            return (
              <View style={{ flex: 1, minHeight: 0 }}>
                {rt.renderStage(current.contribution, {
                  sessionId: tabSessionId,
                  workspaceDirectory: resources.directory,
                  tabKey: current.tabKey,
                  params: current.params,
                  active: () => resources.shown() && resources.active() === current.instance,
                  docked: () => props.docked,
                  fullscreen: resources.fullscreen,
                  stage: {
                    setTabMeta(meta) {
                      current.meta.set(meta);
                    },
                    open(target) {
                      const tabScope =
                        tabSessionId !== null
                          ? ({ kind: 'session', sessionId: tabSessionId } as const)
                          : ({ kind: 'root' } as const);
                      if (typeof target === 'string') {
                        if (resources.openStageUriInScope(target, tabScope)) return true;
                        if (tabSessionId === null) return false;
                        void resources.openLink(tabSessionId, target, () => false);
                        return true;
                      }
                      return resources.openStageRouteInScope(target, tabScope);
                    },
                    openRawFile(fileTarget) {
                      if (tabSessionId === null || !fileTarget || typeof fileTarget !== 'object')
                        return false;
                      resources.openFileRaw(
                        { ...(fileTarget as WorkspaceFileTarget), rawSource: true },
                        undefined,
                        tabSessionId,
                      );
                      return true;
                    },
                    close() {
                      void resources.closeTab({
                        sessionId: tabSessionId,
                        instance: current.instance,
                      });
                    },
                    prompt(payload) {
                      if (tabSessionId === null) return false;
                      return resources.deliverPrompt(tabSessionId, payload, payload.mode);
                    },
                    openOverlay(render) {
                      return resources.openOverlay(render);
                    },
                    publishActiveContext(ctx) {
                      current.activeContext.set(ctx);
                    },
                  },
                })}
              </View>
            );
          }
          const openImageViewer: OpenImageViewer = (image, restoreFocus) =>
            resources.openImageViewer(
              {
                sessionId: current.sessionId,
                instance: current.instance,
                image,
              },
              restoreFocus,
            );
          if (current.kind === 'pr')
            return (
              <PullRequestTab
                sessionId={current.sessionId}
                repo={current.repo}
                number={current.number}
                reviewStore={resources.reviewStore}
                canPrompt={resources.canPrompt}
                deliverPrompt={(text, mode) =>
                  resources.deliverPrompt(current.sessionId, text, mode)
                }
                openFile={(target) => resources.openFile(target)}
                onTitleResolved={(resolved) => resources.updateTabTitle(current.instance, resolved)}
              />
            );
          if (current.kind === 'file')
            return (
              <View style={{ flex: 1, minHeight: 0, padding: 8 }}>
                <CurrentFile
                  model={current.model}
                  openImageViewer={openImageViewer}
                  navigation={resources.fileNavigation(current.model.target, current.sessionId)}
                  canAsk={resources.canPrompt}
                  selectionAsk={{
                    mode: () => resources.selectionAskMode(current.sessionId, current.instance),
                    get viewChat() {
                      return resources.fullscreen()
                        ? () => resources.setFullscreen(false)
                        : undefined;
                    },
                    deliver: (quote, text, mode) => {
                      const allowed = resources.selectionAskMode(
                        current.sessionId,
                        current.instance,
                      );
                      if (allowed === 'unavailable' || (mode === 'send' && allowed !== 'send'))
                        return false;
                      return resources.deliverPrompt(
                        current.sessionId,
                        { quotes: [quote], text },
                        mode,
                      );
                    },
                  }}
                  onAsk={(quote) =>
                    resources.deliverPrompt(current.sessionId, { quotes: [quote] }, 'insert')
                  }
                />
              </View>
            );
          if (current.kind === 'diff')
            return (
              <View style={{ flex: 1, minHeight: 0, padding: 8 }}>
                <CurrentDiff
                  model={current.model}
                  review={resources.diffReview(current.model.target)}
                />
              </View>
            );
          if (current.kind === 'terminal')
            return (
              <View style={{ flex: 1, minHeight: 0, padding: 8, gap: 8 }}>
                <If when={current.model.agentOwned()}>
                  <View
                    style={{
                      flexDirection: 'row',
                      gap: 4,
                      alignItems: 'center',
                    }}
                  >
                    <Button
                      accessibilityLabel={tr('Back to Agent terminals')}
                      onPress={showTerminals('agent-terminals')}
                      tooltip={textTooltip(() => tr('Back to Agent terminals'))}
                      style={{
                        ...controlStyle(),
                        flexDirection: 'row',
                        gap: 4,
                        alignItems: 'center',
                      }}
                      focusStyle={quietFocusStyle()}
                    >
                      <Icon name="back" size={14} color={C.muted} />
                    </Button>
                    <Text
                      tooltip={textTooltip(() => current.title)}
                      style={[
                        { ...captionTextStyle, flex: 1, color: C.muted },
                        { numberOfLines: 1 },
                      ]}
                    >
                      {current.title}
                    </Text>
                  </View>
                </If>
                <Terminal model={current.model} />
              </View>
            );
          if (current.kind === 'media')
            return (
              <View style={{ flex: 1, minHeight: 0 }}>
                <MediaViewer
                  request={{
                    kind: 'attachment',
                    sessionId: current.media.sessionId,
                    source: current.media.source,
                  }}
                  name={current.media.name}
                  mimeType={current.media.mimeType}
                  bytes={current.media.bytes}
                />
              </View>
            );
          return (
            <View style={{ flex: 1, minHeight: 0, padding: 8 }}>
              <OriginalImage image={current.image} openImageViewer={openImageViewer} />
            </View>
          );
        }}
      </Each>

      <If when={sessionId !== null && symbolBatch() !== null}>
        <SymbolLocationsDrawer
          batch={symbolBatch()!}
          pathLabel={(loc) => resources.pathLabel(loc.path)}
          onSelect={(loc, idx) => {
            resources.reviewStore.selectSymbolLocation(sessionId!, idx);
            resources.navigateToLocation(sessionId!, loc);
          }}
          onClose={() => resources.reviewStore.setSymbolBatch(sessionId!, null)}
        />
      </If>

      <If when={sessionId !== null && !inChangesOrPr()}>
        <ReviewBatchBar
          sessionId={sessionId!}
          store={resources.reviewStore}
          canPrompt={resources.canPrompt()}
          onJumpToNote={resources.jumpToNote}
          onDeliver={(text, mode) => resources.deliverPrompt(sessionId!, text, mode)}
        />
      </If>
    </View>
  );
}

function OriginalImage(props: {
  image: Pick<ImagePreview, 'uri'> & {
    title?: string;
    externalUrl?: string;
    hostname?: string;
  };
  openImageViewer: OpenImageViewer;
}) {
  const host = useHost();
  const error = signal('');
  const attempt = signal(0);
  const size = signal<{ width: number; height: number } | null>(null);
  const resolvedUri = signal<string | null>(null);
  let mounted = true;
  cleanup(() => {
    mounted = false;
  });
  const displayTitle = () => props.image.title || tr('Original image');
  const openExternal = () => {
    const url = props.image.externalUrl;
    if (!url) return;
    void host.openBrowser(url).catch((reason) => {
      toast.show({
        id: 'stage-image.open-browser',
        tone: 'danger',
        message: renderText(errorText(reason, 'Could not open link in browser.')),
      });
    });
  };
  return (
    <View style={{ flex: 1, minHeight: 0, gap: 8 }}>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
          <Text
            style={[
              { ...captionTextStyle, color: C.secondary, fontWeight: fontWeights.medium },
              { numberOfLines: 1 },
            ]}
          >
            {props.image.title || tr('Image preview')}
          </Text>
          <If when={Boolean(props.image.hostname)}>
            <Text
              tooltip={textTooltip(() => props.image.externalUrl ?? props.image.hostname!)}
              style={[{ ...captionTextStyle, color: C.muted }, { numberOfLines: 1 }]}
            >
              {props.image.hostname!}
            </Text>
          </If>
        </View>
        <If when={Boolean(props.image.externalUrl)}>
          <Button
            accessibilityLabel={tr('Open in browser')}
            tooltip={textTooltip(() => tr('Open in browser'))}
            onPress={inputAction(openExternal, null)}
            style={{
              ...controlStyle(),
              minHeight: 28,
              paddingHorizontal: 8,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 5,
            }}
            focusStyle={quietFocusStyle()}
          >
            <Icon name="arrow" size={13} color={C.secondary} />
            <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Open in browser')}</Text>
          </Button>
        </If>
      </View>
      <If
        when={!error()}
        else={
          <RegionEmptyError
            tone="danger"
            icon="image"
            title={error()}
            retry={() => {
              error.set('');
              size.set(null);
              resolvedUri.set(null);
              attempt.set(attempt() + 1);
            }}
            secondaryAction={
              props.image.externalUrl
                ? { label: tr('Open in browser'), onPress: openExternal }
                : undefined
            }
          />
        }
      >
        <Each of={[attempt()]} key={(n) => n}>
          {() => (
            <PreviewImageCanvas
              uri={props.image.uri}
              title={displayTitle()}
              onLoad={(value, resolved) => {
                if (!mounted) return;
                size.set(value);
                if (resolved) resolvedUri.set(resolved);
              }}
              onError={(message) => {
                if (mounted) error.set(message);
              }}
            />
          )}
        </Each>
        <If when={size()}>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
            <Text style={{ ...captionTextStyle, flex: 1, color: C.muted }}>
              {size()!.width} × {size()!.height} · {displayTitle()}
            </Text>
            <ImageViewerButton
              open={props.openImageViewer}
              image={{
                uri: resolvedUri() ?? props.image.uri,
                width: size()!.width,
                height: size()!.height,
                title: displayTitle(),
              }}
            />
          </View>
        </If>
      </If>
    </View>
  );
}
