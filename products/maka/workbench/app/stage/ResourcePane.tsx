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
  computed,
  effect,
  fontScale,
  inputAction,
  keymap,
  platform,
  Scroll,
  signal,
  untracked,
  Text,
  View,
  type ViewRef,
} from 'nsh';
import type {
  WorkspaceFileDropTarget,
  WorkspaceViewInput,
} from '../../../../../packages/plugin-sdk/src/workspace-view.js';
import { ChangesStudio } from '../ChangesStudio';
import { hasOpenModalSurface } from '../ModalDialog';
import type { FileDrag } from '../NativeFileTree';
import { headerInsets, inlineTitleBar, PANEL_HEADER_HEIGHT, windowDrag } from '../chrome';
import { CurrentDiff } from '../CurrentDiff';
import { CurrentFile } from '../CurrentFile';
import {
  createDropSession,
  createReorderSession,
  DragGhostOverlay,
  dragSupported,
  type RectBox,
} from '../dragDrop';
import { RegionEmptyError } from '../Feedback';
import { useHost } from '../host';
import { Icon } from '../Icon';
import { errorText, renderText } from '../text';
import { toast } from '../toastStore';
import {
  createImageCanvas,
  galleryImageKey,
  galleryResourceKey,
  type OpenImageViewer,
} from '../ImageViewer';
import { MediaViewer } from '../viewers/MediaViewer';
import { tr, isRtlLayout } from '../locale';
import { PullRequestTab } from '../PullRequestTab';
import { ReviewBatchBar, SymbolLocationsDrawer } from '../ReviewComposer';
import { basenameLabel } from '../reviewState';
import { useBakaNavigation } from '../bakaNavigation';
import { StageLaunchpad } from '../StageLaunchpad';
import { Terminal } from '../Terminal';
import { AgentTerminals, PersonalTerminals, TerminalCloseConfirmDialog } from '../Terminals';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  Tab,
  Tabs,
  Tooltip,
  layeredColor,
  lookRadius,
  resolveButtonRecipe,
  resolveControlStyle,
  resolveFloatingElevation,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveStatusDotColor,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';

const SINGLE_LINE_TEXT = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;
const shortcutLabel = (label: string, keystroke: string) => `${label} · ${keymap.label(keystroke)}`;
import { WorkspaceFiles } from '../WorkspaceFiles';
import { isWorkspacePath, type WorkspaceFileTarget } from '../workspaceFileState';
import { CompactStageHeader, type StageTabDisplay } from './CompactStageHeader';
import { buildImageTabLabels } from './imagePreviewCore';
import { isLaunchpadWorkspaceAllowed } from './launchpadCore';
import type { Resources, ResourceTab, StageSectionTab } from './resources';

/** Bind Stage plugin shortcuts once for any host surface (Conversations or Rooms). */
export function bindStageShortcuts(
  runtime:
    | {
        stages(): readonly import('../../../../../packages/plugin-sdk/src/index.js').UiContributionRef[];
      }
    | undefined,
  resources: Pick<Resources, 'openPluginStage' | 'toggleTerminal'>,
  options?: {
    active?: () => boolean;
    sessionId?: () => string | null;
    run?(action: () => void): void;
  },
) {
  const run = options?.run ?? ((action: () => void) => action());
  effect(() => {
    const bindings: (() => void)[] = [];
    if (platform.os !== 'web') {
      bindings.push(
        keymap.bind(
          'ctrl+`',
          () => {
            if (hasOpenModalSurface()) return;
            if (options?.active && !options.active()) return;
            const sid = options?.sessionId ? options.sessionId() : null;
            run(() => resources.toggleTerminal(sid));
          },
          { when: 'always', overFocused: true },
        ),
      );
    }
    if (runtime) {
      for (const item of runtime.stages()) {
        if (item.declaration.kind === 'stage' && item.declaration.shortcut) {
          bindings.push(
            keymap.bind(item.declaration.shortcut, () => {
              if (hasOpenModalSurface()) return;
              if (options?.active && !options.active()) return;
              const sid = options?.sessionId ? options.sessionId() : undefined;
              if (options?.sessionId && !sid) return;
              run(() => resources.openPluginStage(item, sid ? { sessionId: sid } : undefined));
            }),
          );
        }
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

export function ResourcePane(props: {
  resources: Resources;
  docked: boolean;
  sidebarDocked?: boolean;
  compact?: boolean;
  hidden?: boolean;
  openBesideSession?(sessionId: string): boolean | void;
  fileDropTarget?: WorkspaceViewInput['fileDropTarget'];
}) {
  const resources = props.resources;
  const bakaNavigation = useBakaNavigation();
  const compact = () => props.compact && !resources.fullscreen();
  const visible = () => !props.hidden && resources.shown();
  const sessionId = resources.sessionId();
  const paneScope =
    sessionId !== null ? ({ kind: 'session', sessionId } as const) : ({ kind: 'root' } as const);
  const agent = () => resources.active() === 'agent-terminals';
  const personal = () => resources.active() === 'terminals';
  const terminal = resources.terminals.selected;

  const showTerminals = (kind: 'terminals' | 'agent-terminals') =>
    inputAction(resources.inventory, {
      sessionId,
      kind,
    });

  const tabs = resources.tabs;
  const closeTarget = () => ({ sessionId, instance: resources.instance() });
  const symbolBatch = () =>
    sessionId !== null ? resources.reviewStore.symbolBatch(sessionId) : null;

  let firstControl: ViewRef | undefined;
  const focused = signal(false);
  cleanup(() => {
    resources.setFocused(false);
  });
  effect(() => {
    if (!focused() || !visible() || hasOpenModalSurface()) return;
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
          resources.close(closeTarget());
        },
        { when: 'notEditing' },
      ),
    );
    const historyOptions = platform.os === 'macos' ? undefined : ({ when: 'notEditing' } as const);
    cleanup(keymap.bind('mod+[', () => resources.goBack(), historyOptions));
    cleanup(keymap.bind('mod+]', () => resources.goForward(), historyOptions));
  });

  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const panelBtnFg = (role: 'text' | 'secondary' | 'muted' | 'accentText') => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const btn = resolveButtonRecipe(t, { emphasis: 'quiet', size: 'sm', surface: 'panel' });
    return resolveReadableToneAcross(
      t.surfaces.panel.foregrounds[role],
      [
        bg,
        resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
        resolveOpaqueLayer(btn.pressBackgroundColor, bg),
      ],
      t,
    );
  };
  const activeTabFg = (role: 'text' | 'secondary' | 'muted' | 'accentText') => {
    const t = theme();
    const bg = t.surfaces.group.background;
    const hover = layeredColor(bg, t.colors.text, 'hover', t.dark, t.highContrast);
    const press = layeredColor(bg, t.colors.text, 'press', t.dark, t.highContrast);
    return resolveReadableToneAcross(t.surfaces.group.foregrounds[role], [bg, hover, press], t);
  };
  const tabFg = (role: 'text' | 'secondary' | 'muted' | 'accentText', selected: boolean) =>
    selected ? activeTabFg(role) : panelBtnFg(role);
  const canCloseActiveWithShortcut = platform.os !== 'web' && platform.idiom !== 'terminal';
  const closeTabTooltip = (name: () => string, active: () => boolean) => (
    <Tooltip
      placement="bottom"
      content={(() => {
        const label = tr('Close {name}', { name: name() });
        return canCloseActiveWithShortcut && active() ? shortcutLabel(label, 'mod+w') : label;
      })()}
    />
  );

  effect(() => {
    if (
      !canCloseActiveWithShortcut ||
      !visible() ||
      resources.blocked() ||
      hasOpenModalSurface() ||
      resources.imageViewer() !== null ||
      resources.overlays().length > 0
    )
      return;
    // Keep default `overFocused: false` so a focused Terminal on Windows/Linux retains `Ctrl+W`
    // via its own `for_focus` binding instead of closing the tab.
    return keymap.bind('mod+w', () => resources.closeActive(closeTarget()), { when: 'always' });
  });

  const focusHeader = () => {
    if (!props.hidden && resources.focusRequest() && firstControl) {
      resources.focusHandled();
      if (props.docked || platform.idiom !== 'terminal') firstControl.focus();
    }
  };
  const attachFirstControl = (node: ViewRef) => {
    firstControl = node;
    focusHeader();
  };
  effect(focusHeader);
  effect(() => {
    if (props.hidden) {
      firstControl = undefined;
      focused.set(false);
      resources.setFocused(false);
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
        return resources.humanOnlyTerminal()
          ? {
              icon: 'terminal',
              label: tr('Quick terminal'),
              a11y: tr('Quick terminal (local only)'),
            }
          : { icon: 'terminal', label: tr('Terminal'), a11y: tr('Terminal') };
      case 'agent-terminals':
        return { icon: 'app', label: tr('Agent commands'), a11y: tr('Agent commands') };
    }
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

  const imageTabLabels = computed(() => buildImageTabLabels(tabs(), tr('Original image')));

  const tabDisplayParts = (tab: ReturnType<typeof tabs>[number]): StageTabDisplay => {
    if (tab.kind === 'image') {
      const label = imageTabLabels().get(tab.instance);
      const base = label?.base ?? (tab.image.title?.trim() || tr('Original image'));
      return { text: base, badge: label?.badge ?? null, full: label?.full ?? base };
    }
    if (tab.kind === 'stage') {
      const meta = tab.meta();
      const text = meta.title + (meta.dirty ? ' •' : '');
      return { text, badge: null, full: text };
    }
    if (tab.kind === 'pr' || tab.kind === 'media') {
      return { text: tab.title, badge: null, full: tab.title };
    }
    if (tab.kind === 'diff') {
      const text = basenameLabel(tab.model.target.title);
      return { text, badge: null, full: text };
    }
    const text = basenameLabel(tab.title) + (tab.kind === 'file' && tab.model.dirty() ? ' •' : '');
    return { text, badge: null, full: text };
  };

  const tabIcon = (tab: ReturnType<typeof tabs>[number]): Parameters<typeof Icon>[0]['name'] => {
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
    carries: true,
    getOrder: () => resources.openSections(),
    onCommit: (section, targetIndex) =>
      resources.reorderSection({ sessionId, section, targetIndex }),
  });

  const fileDropTarget = computed(() =>
    sessionId && props.docked && !resources.fullscreen() && !resources.blocked()
      ? (props.fileDropTarget?.(sessionId) ?? null)
      : null,
  );
  const reference = (label: string, rect: RectBox | null | undefined) =>
    rect ? { rect, label: tr('Drop to reference {label}', { label }) } : null;
  const measureChat = async (target: WorkspaceFileDropTarget) => {
    const box = await target.measure();
    return box ? { left: box.x, top: box.y, width: box.width, height: box.height } : null;
  };
  const treeDrag = createDropSession<string, WorkspaceFileDropTarget>({
    async measureTargets() {
      const target = fileDropTarget();
      if (!target) return [];
      const rect = await measureChat(target);
      return rect ? [{ id: 'chat', data: target, rect }] : [];
    },
    canDrop: (_, target) => target.data === fileDropTarget(),
    onDrop(id, target) {
      const file = resources.files.resolveFile(id);
      if (file?.sessionId === sessionId) target.data.insert(file.path);
    },
  });
  const dragFile: FileDrag | undefined =
    dragSupported() && props.fileDropTarget
      ? {
          enabled: () => fileDropTarget() !== null,
          handlers: (entry) =>
            treeDrag.draggableProps(
              () => entry.id,
              () => ({ label: entry.label, icon: 'file', disabled: !fileDropTarget() }),
            ),
        }
      : undefined;
  const fileDrop = (tab: ResourceTab | undefined) => {
    if (!tab) return null;
    const file =
      tab.kind === 'file'
        ? tab.model.target
        : tab.kind === 'stage'
          ? tab.meta().workspaceFile
          : null;
    if (!file || file.sessionId !== sessionId || !isWorkspacePath(file.path)) return null;
    const target = fileDropTarget();
    return target ? { target, path: file.path } : null;
  };
  const draggedFile = (id: string) => fileDrop(tabs().find((tab) => tab.instance === Number(id)));
  const tabReorder = createReorderSession<string>({
    axis: 'horizontal',
    carries: true,
    getOrder: () => tabs().map((t) => String(t.instance)),
    onCommit(id, targetIndex) {
      if (tabs().length > 1) resources.reorderTab({ sessionId, instance: Number(id), targetIndex });
    },
    async measureDropTarget(id) {
      const file = draggedFile(id);
      return file ? measureChat(file.target) : null;
    },
    onDrop(id) {
      const file = draggedFile(id);
      if (file) file.target.insert(file.path);
    },
  });

  function BrowserHeader() {
    return (
      <View
        desktop={props.docked && inlineTitleBar ? windowDrag : undefined}
        style={{
          height: PANEL_HEADER_HEIGHT,
          paddingLeft: 8,
          paddingRight: paddingRight(),
          ...headerInsets(
            !props.sidebarDocked && (!props.docked || resources.fullscreen()),
            true,
            8,
            paddingRight(),
          ),
          borderBottomWidth: 1,
          borderBottomColor: theme().colors.lineSoft,
          flexDirection: 'row',
          alignItems: 'center',
          flexShrink: 0,
          gap: 4,
        }}
      >
        <Button
          emphasis="quiet"
          size="sm"
          surface="panel"
          accessibilityLabel={tr('Go back')}
          tooltip={<Tooltip content={tr('Go back')} placement="bottom" />}
          disabled={!resources.canGoBack()}
          onPress={resources.goBack}
          style={{
            ...resolveControlStyle(theme(), { touch: shared.isTouchIdiom() }),
            width: 28,
            minHeight: 28,
            height: 28,
            paddingHorizontal: 0,
            paddingVertical: 0,
            alignItems: 'center',
          }}
        >
          <Icon name="back" size={14} color={panelBtnFg('secondary')} />
        </Button>
        <Button
          emphasis="quiet"
          size="sm"
          surface="panel"
          accessibilityLabel={tr('Go forward')}
          tooltip={<Tooltip content={tr('Go forward')} placement="bottom" />}
          disabled={!resources.canGoForward()}
          onPress={resources.goForward}
          style={{
            ...resolveControlStyle(theme(), { touch: shared.isTouchIdiom() }),
            width: 28,
            minHeight: 28,
            height: 28,
            paddingHorizontal: 0,
            paddingVertical: 0,
            alignItems: 'center',
          }}
        >
          <Icon name="right" size={14} color={panelBtnFg('secondary')} />
        </Button>

        <Scroll
          horizontal
          focusable={false}
          fadingEdgeLength={12}
          onScroll={() => {
            sectionReorder.invalidate();
            tabReorder.invalidate();
          }}
          style={{ flex: 1, minWidth: 0 }}
        >
          <Tabs
            variant="strip"
            orientation="horizontal"
            accessibilityLabel={tr('Workspace')}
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
                    const selected = () => resources.active() === sec();
                    const meta = () => sectionMeta(sec());
                    const dragging = () => sectionReorder.state()?.id === sec();
                    const lifted = () => sectionReorder.lifted(sec());
                    const shift = sectionReorder.slotMotion(sec());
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
                          borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
                          backgroundColor:
                            selected() || lifted()
                              ? theme().surfaces.group.background
                              : 'transparent',
                          borderWidth: theme().terminal ? 0 : theme().geometry.lineWidth,
                          borderColor:
                            selected() || lifted() ? theme().colors.lineSoft : 'transparent',
                          boxShadow: lifted() ? resolveFloatingElevation(theme()) : undefined,
                          zIndex: lifted() ? 1 : 0,
                          transform: [{ translateX: shift }],
                        }}
                        hoverStyle={
                          selected()
                            ? undefined
                            : { backgroundColor: theme().surfaces.panel.states.hover }
                        }
                      >
                        <View
                          {...dragHandlers}
                          style={{ flexDirection: 'row', alignItems: 'center' }}
                        >
                          <Tab
                            ref={idx() === 0 ? attachFirstControl : undefined}
                            selected={selected()}
                            accessibilityLabel={meta().a11y}
                            onPress={inputAction(resources.inventory, {
                              sessionId,
                              kind: sec(),
                            })}
                            style={{
                              minHeight: theme().terminal ? 26 : 24,
                              height: theme().terminal ? 26 : 24,
                              paddingLeft: 8,
                              paddingRight: 4,
                              borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 7),
                              backgroundColor: 'transparent',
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
                            hoverStyle={undefined}
                            activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
                            focusVisibleStyle={resolveFocusRingStyle(theme())}
                          >
                            <Icon
                              name={meta().icon}
                              size={13}
                              color={selected() ? tabFg('text', true) : tabFg('secondary', false)}
                            />
                            <Text
                              style={[
                                {
                                  ...captionStyle(),
                                  color: selected()
                                    ? tabFg('text', true)
                                    : tabFg('secondary', false),
                                  fontWeight: selected() ? FONT_WEIGHTS.medium : undefined,
                                  flexShrink: 1,
                                  minWidth: 0,
                                },
                                { numberOfLines: 1 },
                              ]}
                            >
                              {meta().label}
                            </Text>
                            <If
                              when={
                                sec() === 'terminals' &&
                                !selected() &&
                                resources.terminals.attention() !== null
                              }
                            >
                              <View
                                testID="terminal-tab-attention-dot"
                                style={{
                                  width: 6,
                                  height: 6,
                                  borderRadius: 3,
                                  flexShrink: 0,
                                  backgroundColor: resolveStatusDotColor(
                                    theme(),
                                    resources.terminals.attention() === 'danger'
                                      ? 'danger'
                                      : resources.terminals.attention() === 'success'
                                        ? 'success'
                                        : 'accent',
                                    'panel',
                                  ),
                                }}
                              />
                            </If>
                          </Tab>
                        </View>
                        <Button
                          emphasis="quiet"
                          size="sm"
                          surface={selected() ? 'group' : 'panel'}
                          accessibilityLabel={tr('Close {name}', { name: meta().label })}
                          tooltip={closeTabTooltip(() => meta().label, selected)}
                          onPress={inputAction(resources.closeSection, {
                            sessionId,
                            section: sec(),
                          })}
                          style={{
                            width: 22,
                            height: 22,
                            minHeight: 22,
                            paddingHorizontal: 0,
                            paddingVertical: 0,
                            marginRight: 2,
                            borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 4),
                            alignItems: 'center',
                            justifyContent: 'center',
                          }}
                        >
                          <Icon name="close" size={12} color={tabFg('muted', selected())} />
                        </Button>
                      </View>
                    );
                  }}
                </Each>
              </View>
            </If>

            {/* File / PR / Diff / Image / Notes Stage Tabs */}
            <If when={tabs().length > 0}>
              <View
                ref={tabReorder.setTrackRef}
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 4,
                  position: 'relative',
                }}
              >
                <Each of={tabs()} key={(tab) => tab.instance}>
                  {(tab, idx) => {
                    const selected = () => resources.active() === tab().instance;
                    const parts = () => tabDisplayParts(tab());
                    const tabLabel = () => (tab().kind === 'image' ? parts().full : tab().title);
                    const tabId = () => String(tab().instance);
                    const dragging = () => tabReorder.state()?.id === tabId();
                    const lifted = () => tabReorder.lifted(tabId());
                    const shift = tabReorder.slotMotion(tabId());
                    const draggable = () => tabs().length > 1 || fileDrop(tab()) !== null;
                    const dragHandlers = tabReorder.draggableProps(tabId, () => ({
                      label: parts().full,
                      icon: tabIcon(tab()),
                      disabled: !draggable(),
                    }));
                    return (
                      <View
                        ref={tabReorder.registerSlot(tabId())}
                        style={{
                          height: 26,
                          flexDirection: 'row',
                          alignItems: 'center',
                          borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
                          backgroundColor:
                            selected() || lifted()
                              ? theme().surfaces.group.background
                              : 'transparent',
                          borderWidth: theme().terminal ? 0 : theme().geometry.lineWidth,
                          borderColor:
                            selected() || lifted() ? theme().colors.lineSoft : 'transparent',
                          boxShadow: lifted() ? resolveFloatingElevation(theme()) : undefined,
                          zIndex: lifted() ? 1 : 0,
                          transform: [{ translateX: shift }],
                          opacity:
                            tabReorder.state()?.dropRect && dragging() && !lifted() ? 0.35 : 1,
                        }}
                        hoverStyle={
                          selected()
                            ? undefined
                            : { backgroundColor: theme().surfaces.panel.states.hover }
                        }
                      >
                        <View
                          {...dragHandlers}
                          style={{ flexDirection: 'row', alignItems: 'center' }}
                        >
                          <Tab
                            ref={
                              resources.openSections().length === 0 && idx() === 0
                                ? attachFirstControl
                                : undefined
                            }
                            selected={selected()}
                            onPress={inputAction(resources.select, {
                              sessionId: tab().sessionId,
                              instance: tab().instance,
                            })}
                            accessibilityLabel={tr('Preview {name}', {
                              name: tabLabel(),
                            })}
                            tooltip={<Tooltip content={tabLabel()} placement="bottom" />}
                            style={{
                              minHeight: theme().terminal ? 26 : 24,
                              height: theme().terminal ? 26 : 24,
                              paddingLeft: 8,
                              paddingRight: 4,
                              borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 7),
                              backgroundColor: 'transparent',
                              flexDirection: 'row',
                              alignItems: 'center',
                              justifyContent: 'flex-start',
                              gap: 6,
                              maxWidth: 192,
                              cursor: draggable() ? (dragging() ? 'grabbing' : 'grab') : 'pointer',
                            }}
                            hoverStyle={undefined}
                            activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
                            focusVisibleStyle={resolveFocusRingStyle(theme())}
                          >
                            <Icon
                              name={tabIcon(tab())}
                              size={13}
                              color={
                                tab().kind === 'pr'
                                  ? tabFg('accentText', selected())
                                  : selected()
                                    ? tabFg('text', true)
                                    : tabFg('secondary', false)
                              }
                            />
                            <Text
                              style={[
                                {
                                  ...captionStyle(),
                                  color: selected()
                                    ? tabFg('text', true)
                                    : tabFg('secondary', false),
                                  fontWeight: selected() ? FONT_WEIGHTS.medium : undefined,
                                  flexShrink: 1,
                                  minWidth: 0,
                                },
                                SINGLE_LINE_TEXT,
                              ]}
                            >
                              {parts().text}
                            </Text>
                            <If when={Boolean(parts().badge)}>
                              <Text
                                style={{
                                  ...captionStyle(),
                                  fontFamily: 'monospace',
                                  color: tabFg('muted', selected()),
                                  flexShrink: 0,
                                }}
                              >
                                {parts().badge!}
                              </Text>
                            </If>
                          </Tab>
                        </View>
                        <Button
                          emphasis="quiet"
                          size="sm"
                          surface={selected() ? 'group' : 'panel'}
                          onPress={inputAction(resources.closeTab, {
                            sessionId: tab().sessionId,
                            instance: tab().instance,
                          })}
                          accessibilityLabel={tr('Close {name}', {
                            name: tabLabel(),
                          })}
                          tooltip={closeTabTooltip(tabLabel, selected)}
                          style={{
                            width: 22,
                            height: 22,
                            minHeight: 22,
                            paddingHorizontal: 0,
                            paddingVertical: 0,
                            marginRight: 2,
                            borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 4),
                            alignItems: 'center',
                            justifyContent: 'center',
                          }}
                        >
                          <Icon name="close" size={12} color={tabFg('muted', selected())} />
                        </Button>
                      </View>
                    );
                  }}
                </Each>
              </View>
            </If>

            {/* + New Tab Button right after the last tab */}
            <Button
              emphasis="quiet"
              size="sm"
              surface="panel"
              accessibilityLabel={tr('New tab')}
              tooltip={<Tooltip content={tr('New tab')} placement="bottom" />}
              onPress={inputAction(resources.openLaunchpad, { sessionId })}
              style={{
                width: 28,
                height: 28,
                minHeight: 28,
                paddingHorizontal: 0,
                paddingVertical: 0,
                borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon name="plus" size={14} color={panelBtnFg('muted')} />
            </Button>
          </Tabs>
        </Scroll>

        {/* Right Stage Controls: Fullscreen / Exit Fullscreen + Close */}
        <If
          when={props.docked && resources.fullscreen()}
          else={
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2, flexShrink: 0 }}>
              <If when={props.docked}>
                <Button
                  emphasis="quiet"
                  size="sm"
                  surface="panel"
                  accessibilityLabel={tr('Enter fullscreen')}
                  tooltip={
                    <Tooltip
                      content={shortcutLabel(tr('Enter fullscreen'), 'shift+mod+f')}
                      placement="bottom"
                    />
                  }
                  onPress={() => resources.setFullscreen(true)}
                  style={{
                    width: 28,
                    height: 28,
                    minHeight: 28,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon name="expand" size={14} color={panelBtnFg('muted')} />
                </Button>
              </If>
              <Button
                emphasis="quiet"
                size="sm"
                surface="panel"
                accessibilityLabel={tr('Close workspace preview')}
                onPress={inputAction(resources.close, closeTarget())}
                tooltip={
                  <Tooltip content={tr('Close workspace preview · Esc')} placement="bottom" />
                }
                style={{
                  width: 28,
                  height: 28,
                  minHeight: 28,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon
                  name={
                    props.docked ? (isRtlLayout() ? 'sidebarCollapse' : 'panelRightClose') : 'close'
                  }
                  size={props.docked ? 15 : 14}
                  color={panelBtnFg('secondary')}
                />
              </Button>
            </View>
          }
        >
          <Button
            emphasis="default"
            size="sm"
            surface="panel"
            fill={theme().surfaces.group.background}
            accessibilityLabel={tr('Exit fullscreen')}
            tooltip={
              <Tooltip
                content={shortcutLabel(tr('Exit fullscreen'), 'shift+mod+f')}
                placement="bottom"
              />
            }
            onPress={() => resources.setFullscreen(false)}
            style={{
              height: 28,
              minHeight: 28,
              paddingHorizontal: 8,
              paddingVertical: 0,
              borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
              borderWidth: theme().highContrast ? theme().geometry.lineWidth : 0,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              flexShrink: 0,
            }}
          >
            <Icon name="minimize" size={13} color={activeTabFg('secondary')} />
            <Text
              style={{
                ...captionStyle(),
                color: activeTabFg('text'),
                fontWeight: FONT_WEIGHTS.medium,
              }}
            >
              {tr('Exit fullscreen')}
            </Text>
          </Button>
        </If>
      </View>
    );
  }

  return (
    <View
      ref={(node) => {
        resources.attach(node);
      }}
      onLayout={({ bounds }) => {
        const scale = Math.max(0.5, fontScale());
        const cellW = 13 * 0.6 * scale;
        const cellH = 18 * scale;
        const bodyW = bounds.size.width - (compact() ? 20 : 16);
        const bodyH = bounds.size.height - PANEL_HEADER_HEIGHT - (compact() ? 12 : 49);
        if (bodyW >= cellW * 2 && bodyH >= cellH) {
          const cols = Math.max(2, Math.min(1024, Math.floor(bodyW / cellW)));
          const rows = Math.max(
            1,
            Math.min(1024, Math.floor(65536 / cols), Math.floor(bodyH / cellH)),
          );
          resources.terminals.setInitialSize({ cols, rows });
        }
      }}
      onFocusIn={() => {
        if (props.hidden) return;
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
        backgroundColor: theme().surfaces.panel.background,
      }}
    >
      <DragGhostOverlay
        active={() => {
          const sec = sectionReorder.state();
          if (sec) {
            return {
              label: sec.label,
              point: sec.point,
              icon: sectionReorder.icon(),
              lit: sec.track,
              unlabelled: true,
            };
          }
          const tab = tabReorder.state();
          if (tab) {
            return {
              label: tab.label,
              point: tab.point,
              icon: tabReorder.icon(),
              unlabelled: !tab.dropRect || (tabs().length > 1 && !tabReorder.away()),
              ...(tab.overDropTarget
                ? { zone: reference(tab.label, tab.dropRect) }
                : { lit: tab.track }),
            };
          }
          const file = treeDrag.state();
          if (file)
            return {
              label: file.label,
              point: file.point,
              icon: treeDrag.icon(),
              zone: reference(file.label, file.target?.rect),
            };
          return null;
        }}
      />
      <If when={!props.hidden}>
        <If when={compact()} else={<BrowserHeader />}>
          <CompactStageHeader
            resources={resources}
            docked={props.docked}
            attachFirstControl={attachFirstControl}
            sectionMeta={sectionMeta}
            tabDisplayParts={tabDisplayParts}
            tabIcon={tabIcon}
          />
        </If>
      </If>

      {/* New Tab Launchpad */}
      <If when={resources.active() === 'launchpad'}>
        <StageLaunchpad
          sessionId={sessionId}
          hideWorkspaceTools={() => resources.hideWorkspaceTools(sessionId)}
          canOpenHumanQuickTerminal={() => resources.canOpenHumanQuickTerminal(sessionId)}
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
      <If when={resources.openSections().includes('files')}>
        <View
          // Without a size the list would lose its place, so another tab covers it instead.
          style={{
            padding: 8,
            ...(resources.active() === 'files'
              ? { flex: 1, minHeight: 0 }
              : {
                  position: 'absolute',
                  top: PANEL_HEADER_HEIGHT,
                  left: 0,
                  right: 0,
                  bottom: 0,
                  visibility: 'hidden',
                  pointerEvents: 'none',
                }),
          }}
        >
          <WorkspaceFiles model={resources.files} dragFile={dragFile} />
        </View>
      </If>

      {/* Personal Terminal workspace: kept mounted across Stage tab switches for zero flicker */}
      <If when={resources.openSections().includes('terminals')}>
        <View
          testID="terminal-page"
          style={{
            flex: 1,
            minHeight: 0,
            padding: compact() ? 0 : 8,
            flexDirection: 'column',
            display: personal() ? 'flex' : 'none',
          }}
        >
          <PersonalTerminals
            model={resources.terminals}
            cwd={() => (resources.humanOnlyTerminal() ? undefined : resources.directory())}
            compact={compact()}
            active={() => visible() && personal()}
            humanOnly={resources.humanOnlyTerminal}
            canAskAgent={() =>
              !resources.humanOnlyTerminal() && sessionId !== null && resources.canPrompt()
            }
            openFile={(target, cwd, line, column) => {
              if (resources.humanOnlyTerminal() || sessionId === null) return;
              resources.openTerminalFile(sessionId, target, cwd, line, column);
            }}
            askAgent={(quote) => {
              if (resources.humanOnlyTerminal() || sessionId === null || !resources.canPrompt()) {
                return;
              }
              resources.deliverPrompt(sessionId, { quotes: [quote] }, 'insert');
            }}
          />
        </View>
      </If>

      <TerminalCloseConfirmDialog model={resources.terminals} hidden={props.hidden} />

      {/* Agent Commands inventory & live output viewer */}
      <If when={agent()}>
        <View testID="agent-terminal-page" style={{ flex: 1, minHeight: 0, padding: 8, gap: 4 }}>
          <If when={!terminal() || !terminal()!.agentOwned()}>
            <AgentTerminals
              model={resources.terminals}
              running={resources.runningAgentTerminals()}
              finished={resources.finishedAgentTerminals()}
              open={resources.showTerminal}
              openShellInDir={
                sessionId !== null && platform.os !== 'web'
                  ? (cwd) => resources.openShellInDir(sessionId, cwd)
                  : undefined
              }
            />
          </If>
          <Each
            of={terminal() && terminal()!.agentOwned() ? [terminal()!] : []}
            key={(model) => model.target.ref}
          >
            {(item) => {
              const model = item();
              return (
                <Terminal
                  model={model}
                  active={() => visible() && agent()}
                  back={resources.terminals.clearAgent}
                  actions={{
                    fontSize: resources.terminals.fontSize,
                    optionAsAlt: resources.terminals.optionAsAlt,
                    zoomIn: resources.terminals.zoomIn,
                    zoomOut: resources.terminals.zoomOut,
                    resetZoom: resources.terminals.resetZoom,
                    split: () => {},
                    newTab: () => {},
                    closePane: resources.terminals.clearAgent,
                    openFile: (target, cwd, line, column) => {
                      if (sessionId !== null) {
                        resources.openTerminalFile(sessionId, target, cwd, line, column);
                      }
                    },
                    askAgent:
                      sessionId !== null && resources.canPrompt()
                        ? (quote) => {
                            resources.deliverPrompt(sessionId, { quotes: [quote] }, 'insert');
                          }
                        : undefined,
                  }}
                />
              );
            }}
          </Each>
        </View>
      </If>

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
                  workspaceDirectory: () =>
                    resources.hideWorkspaceTools(tabSessionId) ? undefined : resources.directory(),
                  workspaceAvailable: () =>
                    isLaunchpadWorkspaceAllowed(
                      tabSessionId,
                      resources.hideWorkspaceTools(tabSessionId),
                    ),
                  tabKey: current.tabKey,
                  params: current.params,
                  active: () => visible() && resources.active() === current.instance,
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
                    openFile(target) {
                      const sid =
                        target.sessionId ?? tabSessionId ?? resources.sessionId() ?? undefined;
                      return resources.openFileSourceRef({ ...target, sessionId: sid });
                    },
                    openDiff(target) {
                      const sid =
                        target.sessionId ?? tabSessionId ?? resources.sessionId() ?? undefined;
                      return resources.openDiffSourceRef({ ...target, sessionId: sid });
                    },
                    openBesideSession(targetSessionId) {
                      if (props.openBesideSession) {
                        const result = props.openBesideSession(targetSessionId);
                        return result !== false;
                      }
                      const nav = bakaNavigation;
                      const rootId = nav?.work.draftRootId();
                      if (nav?.work && rootId) {
                        nav.work.openBeside({
                          rootId,
                          sessionId: targetSessionId,
                          kind: 'agent',
                        });
                        return true;
                      }
                      return false;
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
                ...(current.kind === 'image' ? { sourceUri: current.image.uri } : {}),
              },
              restoreFocus,
            );
          if (current.kind === 'pr')
            return (
              <PullRequestTab
                sessionId={current.sessionId}
                repo={current.repo}
                number={current.number}
                shown={current.shown}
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
                  openFile={(target) => resources.openFile(target, undefined, current.sessionId)}
                  canAsk={resources.canPrompt}
                  selectionAsk={{
                    insideDialog: platform.idiom === 'terminal' && !props.docked,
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
              <OriginalImage
                image={current.image}
                visible={visible}
                focused={focused}
                displayTitle={() => tabDisplayParts(current).full}
                active={() =>
                  visible() &&
                  !resources.blocked() &&
                  resources.imageViewer() === null &&
                  resources.overlays().length === 0
                }
                openImageViewer={openImageViewer}
              />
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

type StageImage = Extract<ResourceTab, { kind: 'image' }>['image'];
function OriginalImageCanvas(props: {
  image: StageImage;
  focused(): boolean;
  displayTitle(): string;
  active(): boolean;
  openExternal(): void;
  openImageViewer: OpenImageViewer;
}) {
  const error = signal('');
  const page = props.image.page;
  const index = () => page()?.index ?? 0;
  const count = () => page()?.images.length ?? 1;
  const image = () => page()?.item ?? { uri: props.image.uri, title: props.displayTitle() };
  let previousButton: ViewRef | undefined;
  let nextButton: ViewRef | undefined;
  let focusedPager: -1 | 1 | undefined;
  const go = (step: -1 | 1) => {
    const target = index() + step;
    const next = page()?.images[target];
    if (!next) return;
    // A pointer press can leave the pane unfocused. Never move focus away from another control.
    const transfer = focusedPager === step || !props.focused();
    props.image.selection.set(galleryImageKey(next));
    if (transfer && target === 0) nextButton?.focus();
    if (transfer && target === count() - 1) previousButton?.focus();
  };
  effect(() => {
    if (!props.active() || !props.focused() || count() < 2 || hasOpenModalSurface()) return;
    cleanup(
      keymap.bind({ left: () => go(-1), right: () => go(1) }, { when: 'notEditing', repeat: true }),
    );
  });
  const resolvedUri = signal<string | null>(null);
  let mounted = true;
  let fullscreenButton: ViewRef | undefined;
  cleanup(() => {
    mounted = false;
  });
  const canvas = createImageCanvas(image, {
    inline: true,
    loaded(_value, resolved) {
      if (!mounted) return;
      if (resolved && !page()) resolvedUri.set(resolved);
    },
    failed(message) {
      if (mounted) error.set(message);
    },
  });
  effect(() => {
    if (!props.active() || !canvas.size() || hasOpenModalSurface()) return;
    const key = galleryImageKey(image());
    const unbind = keymap.bind(
      {
        plus: () => canvas.control({ key, kind: 'in' }),
        'shift+plus': () => canvas.control({ key, kind: 'in' }),
        minus: () => canvas.control({ key, kind: 'out' }),
        '0': () => canvas.control({ key, kind: 'fit' }),
        '1': () => canvas.control({ key, kind: 'actual' }),
      },
      { when: 'notEditing', repeat: true },
    );
    cleanup(unbind);
  });
  const resourceKey = computed(() => galleryResourceKey(image()));
  effect(() => {
    resourceKey();
    error.set('');
    untracked(canvas.resetFit);
  });
  const openFullscreen = () => {
    const dimensions = canvas.size();
    if (!mounted || (!dimensions && !page())) return;
    const original = fullscreenButton;
    props.openImageViewer(
      page()?.item ?? {
        uri: resolvedUri() ?? props.image.uri,
        ...dimensions,
        title: props.displayTitle(),
      },
      () => {
        if (!mounted || !original || fullscreenButton !== original) return false;
        original.focus();
        return true;
      },
    );
  };
  const theme = () => useResolvedTheme();
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const toolbarFg = (role: 'secondary' | 'muted') => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const btn = resolveButtonRecipe(t, { emphasis: 'quiet', size: 'sm', surface: 'panel' });
    return resolveReadableToneAcross(
      t.surfaces.panel.foregrounds[role],
      [
        bg,
        resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
        resolveOpaqueLayer(btn.pressBackgroundColor, bg),
      ],
      t,
    );
  };
  const controlButtonStyle = () => ({
    width: 28,
    height: 28,
    minHeight: 28,
    paddingHorizontal: 0,
    paddingVertical: 0,
    borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
    alignItems: 'center' as const,
    justifyContent: 'center' as const,
    flexShrink: 0,
  });
  return (
    <View style={{ flex: 1, minHeight: 0, gap: 8 }}>
      <View testID="stage-image-content" style={{ flex: 1, minHeight: 0 }}>
        <If
          when={!error()}
          else={
            <RegionEmptyError
              tone="danger"
              icon="image"
              title={error()}
              retry={() => error.set('')}
              secondaryAction={
                props.image.externalUrl
                  ? { label: tr('Open in browser'), onPress: props.openExternal }
                  : undefined
              }
            />
          }
        >
          <canvas.Canvas />
        </If>
      </View>
      <View
        testID="image-preview-footer"
        style={{
          height: 32,
          flexShrink: 0,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
        }}
      >
        <If when={count() > 1}>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2, flexShrink: 0 }}>
            <Button
              emphasis="quiet"
              size="sm"
              surface="panel"
              pressScale="icon"
              ref={(node) => {
                previousButton = node;
              }}
              accessibilityLabel={tr('Previous image')}
              tooltip={<Tooltip content={tr('Previous image · ←')} />}
              disabled={index() === 0}
              onFocusIn={() => {
                focusedPager = -1;
              }}
              onFocusOut={() => {
                focusedPager = undefined;
              }}
              onPress={() => go(-1)}
              style={controlButtonStyle()}
            >
              <Icon name="back" size={14} color={toolbarFg('secondary')} />
            </Button>
            <Text
              style={{
                ...captionStyle(),
                fontFamily: 'monospace',
                fontVariant: ['tabular-nums'],
                color: theme().surfaces.panel.foregrounds.secondary,
              }}
            >
              {`${index() + 1}/${count()}`}
            </Text>
            <Button
              emphasis="quiet"
              size="sm"
              surface="panel"
              pressScale="icon"
              ref={(node) => {
                nextButton = node;
              }}
              accessibilityLabel={tr('Next image')}
              tooltip={<Tooltip content={tr('Next image · →')} />}
              disabled={index() === count() - 1}
              onFocusIn={() => {
                focusedPager = 1;
              }}
              onFocusOut={() => {
                focusedPager = undefined;
              }}
              onPress={() => go(1)}
              style={controlButtonStyle()}
            >
              <Icon name="right" size={14} color={toolbarFg('secondary')} />
            </Button>
          </View>
        </If>
        <Text
          testID="image-preview-dimensions"
          style={[
            {
              ...captionStyle(),
              fontFamily: 'monospace',
              fontVariant: ['tabular-nums'],
              flex: 1,
              minWidth: 0,
              color: theme().surfaces.panel.foregrounds.muted,
            },
            SINGLE_LINE_TEXT,
          ]}
        >
          {canvas.size() ? `${canvas.size()!.width} × ${canvas.size()!.height}` : ''}
        </Text>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2, flexShrink: 0 }}>
          <Button
            emphasis="quiet"
            size="sm"
            surface="panel"
            pressScale="icon"
            accessibilityLabel={tr('Zoom image out')}
            tooltip={<Tooltip content={shortcutLabel(tr('Zoom image out'), 'minus')} />}
            disabled={!canvas.size()}
            onPress={() => canvas.control({ key: galleryImageKey(image()), kind: 'out' })}
            style={controlButtonStyle()}
          >
            <Icon name="minus" size={14} color={toolbarFg('secondary')} />
          </Button>
          <Button
            emphasis="quiet"
            size="sm"
            surface="panel"
            testID="image-preview-zoom-toggle"
            accessibilityLabel={
              canvas.nextToggleKind() === 'actual'
                ? tr('Show image at actual size')
                : tr('Fit image to window')
            }
            tooltip={
              <Tooltip
                content={
                  canvas.nextToggleKind() === 'actual'
                    ? shortcutLabel(tr('Show image at actual size'), '1')
                    : shortcutLabel(tr('Fit image to window'), '0')
                }
              />
            }
            disabled={!canvas.size()}
            onPress={canvas.toggleZoom}
            style={{
              height: 28,
              minHeight: 28,
              minWidth: 48,
              paddingHorizontal: 6,
              paddingVertical: 0,
              borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
              alignItems: 'center',
              justifyContent: 'center',
              flexShrink: 0,
            }}
          >
            <Text
              style={{
                ...captionStyle(),
                fontFamily: 'monospace',
                fontVariant: ['tabular-nums'],
                color: toolbarFg('secondary'),
              }}
            >
              {canvas.size() ? `${canvas.zoomPercent()}%` : ''}
            </Text>
          </Button>
          <Button
            emphasis="quiet"
            size="sm"
            surface="panel"
            pressScale="icon"
            accessibilityLabel={tr('Zoom image in')}
            tooltip={<Tooltip content={shortcutLabel(tr('Zoom image in'), 'plus')} />}
            disabled={!canvas.size()}
            onPress={() => canvas.control({ key: galleryImageKey(image()), kind: 'in' })}
            style={controlButtonStyle()}
          >
            <Icon name="plus" size={14} color={toolbarFg('secondary')} />
          </Button>
          <View
            style={{
              width: 1,
              height: 14,
              backgroundColor: theme().colors.lineSoft,
              marginHorizontal: 2,
              flexShrink: 0,
            }}
          />
          <Button
            emphasis="quiet"
            size="sm"
            surface="panel"
            ref={(node) => {
              fullscreenButton = node;
            }}
            pressScale="icon"
            accessibilityLabel={tr('Open image full screen')}
            tooltip={<Tooltip content={tr('Open full screen')} />}
            disabled={!canvas.size() && !page()}
            onPress={openFullscreen}
            style={controlButtonStyle()}
          >
            <Icon name="expand" size={14} color={toolbarFg('secondary')} />
          </Button>
        </View>
      </View>
    </View>
  );
}

function OriginalImage(props: {
  visible(): boolean;
  image: StageImage;
  focused(): boolean;
  displayTitle(): string;
  active(): boolean;
  openImageViewer: OpenImageViewer;
}) {
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const host = useHost();
  effect(() => {
    if (!props.visible()) return;
    props.image.visible.set(true);
    cleanup(() => props.image.visible.set(false));
  });
  const showSourceHeader = () => Boolean(props.image.externalUrl || props.image.hostname);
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
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const linkBtnFg = (role: 'text' | 'secondary') => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const btn = resolveButtonRecipe(t, { emphasis: 'quiet', size: 'sm', surface: 'panel' });
    return resolveReadableToneAcross(
      t.surfaces.panel.foregrounds[role],
      [
        bg,
        resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
        resolveOpaqueLayer(btn.pressBackgroundColor, bg),
      ],
      t,
    );
  };
  return (
    <View style={{ flex: 1, minHeight: 0, gap: 8 }}>
      <If when={showSourceHeader()}>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
          <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
            <Text
              style={[
                {
                  ...captionStyle(),
                  color: theme().surfaces.panel.foregrounds.secondary,
                  fontWeight: FONT_WEIGHTS.medium,
                },
                { numberOfLines: 1 },
              ]}
            >
              {props.displayTitle()}
            </Text>
            <If when={Boolean(props.image.hostname)}>
              <Text
                tooltip={<Tooltip content={props.image.externalUrl ?? props.image.hostname!} />}
                style={[
                  { ...captionStyle(), color: theme().surfaces.panel.foregrounds.muted },
                  { numberOfLines: 1 },
                ]}
              >
                {props.image.hostname!}
              </Text>
            </If>
          </View>
          <If when={Boolean(props.image.externalUrl)}>
            <Button
              emphasis="quiet"
              size="sm"
              surface="panel"
              accessibilityLabel={tr('Open in browser')}
              tooltip={<Tooltip content={tr('Open in browser')} />}
              onPress={inputAction(openExternal, null)}
              style={{
                ...resolveControlStyle(theme(), { touch: shared.isTouchIdiom() }),
                minHeight: 28,
                paddingHorizontal: 8,
                flexDirection: 'row',
                alignItems: 'center',
                gap: 5,
              }}
            >
              <Icon name="arrow" size={13} color={linkBtnFg('secondary')} />
              <Text style={{ ...captionStyle(), color: linkBtnFg('text') }}>
                {tr('Open in browser')}
              </Text>
            </Button>
          </If>
        </View>
      </If>
      <OriginalImageCanvas
        image={props.image}
        focused={props.focused}
        displayTitle={props.displayTitle}
        active={props.active}
        openExternal={openExternal}
        openImageViewer={props.openImageViewer}
      />
    </View>
  );
}
