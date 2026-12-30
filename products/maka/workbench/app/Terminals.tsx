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

import { computed, inputAction, List, platform, Scroll, signal, Text, View } from 'nsh';
import type { QuoteRef, ResourceUpdate } from '../../../../packages/plugin-sdk/src/index.js';
import { appUpdater } from './appUpdater';
import { InlineCallout, RegionEmptyError } from './Feedback';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { Icon } from './Icon';
import { tr } from './locale';
import { SettingsButton } from './SettingsPage';
import { Terminal, type TerminalPaneActions } from './Terminal';
import {
  clampRatio,
  formatShellLabel,
  paneCount,
  terminalShortcut,
  type LayoutNode,
  type ShellTab,
} from './terminalLayout';
import { terminalRunning, terminalStatus, type TerminalsModel } from './terminalState';
import {
  Button,
  C,
  captionTextStyle,
  codeTextStyle,
  controlHoverStyle,
  controlStyle,
  fontWeights,
  layered,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  shortcut,
  singleLineText,
  textTooltip,
} from './ui';

type TerminalRow = ReturnType<TerminalsModel['entries']>[number];

export function shellLabel(
  model: TerminalsModel,
  ref: string,
  compact = false,
): { label: string; tooltip: string } {
  const m = model.modelForRef(ref);
  if (m) {
    return formatShellLabel({
      oscTitle: compact ? undefined : m.oscTitle(),
      cwd: compact ? undefined : m.liveCwd(),
      command: m.entry().result.cmd,
    });
  }
  const row = model.shells().find((s) => s.value().result.ref === ref);
  if (row) {
    const res = row.value().result;
    return formatShellLabel({
      cwd: compact ? undefined : res.cwd,
      command: res.cmd,
    });
  }
  return { label: tr('Terminal'), tooltip: tr('Terminal') };
}

export function cannotStartTerminal(model: TerminalsModel) {
  return model.closingAll() || model.starting() || !model.known() || !!model.pending().length;
}

export function PersonalTerminals(props: {
  compact?: boolean;
  model: TerminalsModel;
  cwd?: string | (() => string | undefined);
  active: () => boolean;
  humanOnly?: () => boolean;
  canAskAgent?: () => boolean;
  openFile?(target: string, cwd: string, line?: number, column?: number): void;
  askAgent?(quote: QuoteRef): void;
}) {
  const model = props.model;
  const resolvedCwd = () => (typeof props.cwd === 'function' ? props.cwd() : props.cwd);
  const tabs = model.shellTabs;
  const currentTab = model.activeTab;
  const hasTabs = () => tabs().length > 0;
  const multiPane = () => {
    const t = currentTab();
    return t ? paneCount(t.root) > 1 : false;
  };
  const zoomed = () => Boolean(currentTab()?.zoomedRef);

  function ShellStrip() {
    return (
      <View testID="shell-strip" style={{ gap: 4, flexShrink: 0 }}>
        <If
          when={hasTabs()}
          else={
            <If
              when={!model.error() && !model.pending().length && model.opening()}
              else={
                <View style={{ gap: 8, paddingVertical: 20, alignItems: 'center' }}>
                  <Icon name="terminal" size={20} color={C.muted} />
                  <If when={resolvedCwd()}>
                    <Directory path={resolvedCwd()!} />
                  </If>
                  <StartTerminal model={model} iconOnly={false} />
                </View>
              }
            >
              <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Starting shell…')}</Text>
            </If>
          }
        >
          <View style={{ flexDirection: 'row', gap: 4, alignItems: 'center', flexShrink: 0 }}>
            <Scroll horizontal focusable={false} style={{ flex: 1, minWidth: 0 }}>
              <View style={{ flexDirection: 'row', gap: 4, alignItems: 'center' }}>
                <Each of={tabs()} key={(tab) => tab.id}>
                  {(tab) => {
                    const selected = () => currentTab()?.id === tab().id;
                    const info = () => shellLabel(model, tab().activeRef);
                    const count = () => paneCount(tab().root);
                    const busy = () => model.closingAll() || model.closing().has(tab().activeRef);
                    return (
                      <View
                        testID={`shell-tab-${tab().id}`}
                        style={{
                          height: 26,
                          flexDirection: 'row',
                          alignItems: 'center',
                          borderRadius: radius(8),
                          backgroundColor: selected() ? layered(C.card, 'selected') : 'transparent',
                          borderWidth: 1,
                          borderColor: selected() ? C.lineSoft : 'transparent',
                        }}
                      >
                        <Button
                          selected={selected()}
                          disabled={busy()}
                          accessibilityLabel={info().label}
                          tooltip={textTooltip(() => info().tooltip, 'bottom')}
                          onPress={() => model.selectTab(tab().id)}
                          style={{
                            height: 24,
                            paddingLeft: 8,
                            paddingRight: 4,
                            borderRadius: radius(7),
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 5,
                            maxWidth: 210,
                          }}
                          hoverStyle={quietHoverStyle()}
                          activeStyle={quietActiveStyle()}
                          focusStyle={quietFocusStyle()}
                        >
                          <Icon name="terminal" size={12} color={selected() ? C.text : C.muted} />
                          <Text
                            style={[
                              {
                                ...captionTextStyle,
                                color: selected() ? C.text : C.secondary,
                                fontWeight: selected() ? fontWeights.medium : undefined,
                                flexShrink: 1,
                                minWidth: 0,
                              },
                              singleLineText,
                            ]}
                          >
                            {info().label}
                          </Text>
                          <If when={count() > 1}>
                            <Text
                              style={{
                                ...captionTextStyle,
                                color: C.muted,
                                fontVariant: ['tabular-nums'],
                              }}
                            >
                              {String(count())}
                            </Text>
                          </If>
                        </Button>
                        <Button
                          accessibilityLabel={tr('Close {name}', { name: info().label })}
                          tooltip={textTooltip(
                            () => tr('Close {name}', { name: info().label }),
                            'bottom',
                          )}
                          disabled={busy()}
                          onPress={() => model.requestCloseTab(tab().id)}
                          style={{
                            width: 22,
                            height: 22,
                            marginRight: 2,
                            alignItems: 'center',
                            justifyContent: 'center',
                            borderRadius: radius(4),
                          }}
                          hoverStyle={controlHoverStyle()}
                          activeStyle={{ backgroundColor: C.pressed }}
                          focusStyle={quietFocusStyle()}
                        >
                          <Icon name="close" size={11} color={C.muted} />
                        </Button>
                      </View>
                    );
                  }}
                </Each>
              </View>
            </Scroll>

            {/* Compact split / zoom / new-shell utility cluster */}
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2, flexShrink: 0 }}>
              <Button
                testID="terminal-split-right"
                accessibilityLabel={tr('Split Right')}
                tooltip={textTooltip(
                  () =>
                    shortcut(
                      tr('Split Right'),
                      terminalShortcut('splitRight', platform.os === 'macos'),
                    ),
                  'bottom',
                )}
                disabled={model.starting() || model.closingAll() || !model.known()}
                onPress={() => void model.splitFocused('row')}
                style={{
                  width: 26,
                  height: 26,
                  borderRadius: radius(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
                hoverStyle={quietHoverStyle()}
                activeStyle={quietActiveStyle()}
                focusStyle={quietFocusStyle()}
              >
                <Icon name="split" size={14} color={C.secondary} />
              </Button>
              <Button
                testID="terminal-split-down"
                accessibilityLabel={tr('Split Down')}
                tooltip={textTooltip(
                  () =>
                    shortcut(
                      tr('Split Down'),
                      terminalShortcut('splitDown', platform.os === 'macos'),
                    ),
                  'bottom',
                )}
                disabled={model.starting() || model.closingAll() || !model.known()}
                onPress={() => void model.splitFocused('col')}
                style={{
                  width: 26,
                  height: 26,
                  borderRadius: radius(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
                hoverStyle={quietHoverStyle()}
                activeStyle={quietActiveStyle()}
                focusStyle={quietFocusStyle()}
              >
                <View style={{ transform: [{ rotate: '90deg' }] }}>
                  <Icon name="split" size={14} color={C.secondary} />
                </View>
              </Button>
              <If when={multiPane()}>
                <Button
                  testID="terminal-toggle-zoom"
                  accessibilityLabel={zoomed() ? tr('Restore Pane') : tr('Zoom Pane')}
                  tooltip={textTooltip(
                    () =>
                      shortcut(
                        zoomed() ? tr('Restore Pane') : tr('Zoom Pane'),
                        terminalShortcut('toggleZoom', platform.os === 'macos'),
                      ),
                    'bottom',
                  )}
                  onPress={() => model.toggleZoom()}
                  style={{
                    width: 26,
                    height: 26,
                    borderRadius: radius(6),
                    alignItems: 'center',
                    justifyContent: 'center',
                    backgroundColor: zoomed() ? layered(C.card, 'selected') : 'transparent',
                  }}
                  hoverStyle={quietHoverStyle()}
                  activeStyle={quietActiveStyle()}
                  focusStyle={quietFocusStyle()}
                >
                  <Icon
                    name={zoomed() ? 'minimize' : 'expand'}
                    size={13}
                    color={zoomed() ? C.text : C.secondary}
                  />
                </Button>
              </If>
              <StartTerminal model={model} iconOnly />
            </View>
          </View>
        </If>
      </View>
    );
  }

  return (
    <View testID="personal-terminals" style={{ flex: 1, minHeight: 0, gap: 6 }}>
      <If when={!props.compact || !hasTabs()}>
        <ShellStrip />
      </If>
      <If
        when={
          (!appUpdater.isInstalling() && Boolean(model.error())) ||
          (model.known() && model.pending().length > 0)
        }
      >
        <InlineCallout
          tone={!appUpdater.isInstalling() && model.error() ? 'danger' : 'info'}
          message={
            (!appUpdater.isInstalling() && model.error()) || tr('Checking terminal command status…')
          }
        />
      </If>

      {/* Active shell tab's binary split layout */}
      <Each of={tabs()} key={(tab) => tab.id}>
        {(tab) => {
          const tabVisible = () => props.active() && currentTab()?.id === tab().id;
          return (
            <View
              style={{
                flex: 1,
                minHeight: 0,
                display: tabVisible() ? 'flex' : 'none',
              }}
            >
              <ShellTabBody
                model={model}
                tab={tab}
                active={tabVisible}
                compact={props.compact}
                humanOnly={props.humanOnly}
                canAskAgent={props.canAskAgent}
                openFile={props.openFile}
                askAgent={props.askAgent}
              />
            </View>
          );
        }}
      </Each>
    </View>
  );
}

/** Unified confirmation dialog shared by Cmd+W, pane ×, secondary Shell tab ×, and Stage top-bar Close Terminal. */
export function TerminalCloseConfirmDialog(props: { model: TerminalsModel; hidden?: boolean }) {
  const model = props.model;
  return (
    <ModalDialog
      open={!props.hidden && Boolean(model.pendingCloseConfirm())}
      size="alert"
      onCancel={model.cancelPendingClose}
    >
      <DialogHeader
        title={tr('Close running terminal?')}
        detail={tr('A command is still running in this terminal pane.')}
      />
      <DialogFooter>
        <SettingsButton
          label={tr('Cancel')}
          tone="quiet"
          autoFocus
          onPress={model.cancelPendingClose}
        />
        <SettingsButton label={tr('Close')} tone="danger" onPress={model.confirmPendingClose} />
      </DialogFooter>
    </ModalDialog>
  );
}

function ShellTabBody(props: {
  model: TerminalsModel;
  tab: () => ShellTab;
  active: () => boolean;
  compact?: boolean;
  humanOnly?: () => boolean;
  canAskAgent?: () => boolean;
  openFile?(target: string, cwd: string, line?: number, column?: number): void;
  askAgent?(quote: QuoteRef): void;
}) {
  const multi = () => paneCount(props.tab().root) > 1;
  return (
    <If
      when={Boolean(props.tab().zoomedRef)}
      else={
        <SplitNodeView
          model={props.model}
          tabId={props.tab().id}
          node={() => props.tab().root}
          activeRef={() => props.tab().activeRef}
          multiPane={multi}
          zoomed={() => false}
          active={props.active}
          compact={props.compact}
          humanOnly={props.humanOnly}
          canAskAgent={props.canAskAgent}
          openFile={props.openFile}
          askAgent={props.askAgent}
        />
      }
    >
      <PaneLeafView
        model={props.model}
        refId={props.tab().zoomedRef!}
        focused={() => true}
        multiPane={multi}
        zoomed={() => true}
        active={props.active}
        compact={props.compact}
        humanOnly={props.humanOnly}
        canAskAgent={props.canAskAgent}
        openFile={props.openFile}
        askAgent={props.askAgent}
      />
    </If>
  );
}

function SplitNodeView(props: {
  model: TerminalsModel;
  tabId: string;
  node: () => LayoutNode;
  activeRef: () => string;
  multiPane: () => boolean;
  zoomed: () => boolean;
  active: () => boolean;
  compact?: boolean;
  humanOnly?: () => boolean;
  canAskAgent?: () => boolean;
  openFile?(target: string, cwd: string, line?: number, column?: number): void;
  askAgent?(quote: QuoteRef): void;
}) {
  const containerSize = signal({ w: 0, h: 0 });
  const dragging = signal<{
    splitId: string;
    direction: 'row' | 'col';
    startPos: number;
    startRatio: number;
  } | null>(null);
  let lastDividerPress = 0;

  return (
    <If
      when={props.node().kind === 'split'}
      else={
        <PaneLeafView
          model={props.model}
          refId={(props.node() as Extract<LayoutNode, { kind: 'pane' }>).ref}
          focused={() =>
            props.activeRef() === (props.node() as Extract<LayoutNode, { kind: 'pane' }>).ref
          }
          multiPane={props.multiPane}
          zoomed={props.zoomed}
          active={props.active}
          compact={props.compact}
          humanOnly={props.humanOnly}
          canAskAgent={props.canAskAgent}
          openFile={props.openFile}
          askAgent={props.askAgent}
        />
      }
    >
      {(() => {
        const splitNode = () => props.node() as Extract<LayoutNode, { kind: 'split' }>;
        const isRow = () => splitNode().direction === 'row';
        const ratio = () => splitNode().ratio;
        const onMove = (pageX: number, pageY: number) => {
          const d = dragging();
          if (!d) return;
          const total = d.direction === 'row' ? containerSize().w : containerSize().h;
          if (total <= 1) return;
          const cur = d.direction === 'row' ? pageX : pageY;
          const next = clampRatio(d.startRatio + (cur - d.startPos) / total);
          props.model.updateSplitRatio(props.tabId, d.splitId, next);
        };
        return (
          <View
            onLayout={({ bounds }) => {
              containerSize.set({ w: bounds.size.width, h: bounds.size.height });
            }}
            onMouseMove={(e) => {
              if (dragging()) onMove(e.pagePosition.x, e.pagePosition.y);
            }}
            onMouseUp={() => {
              if (dragging()) dragging.set(null);
            }}
            onTouchMove={(e) => {
              if (!dragging()) return;
              const pt = e.touches[0];
              if (pt) onMove(pt.pageX, pt.pageY);
            }}
            onTouchEnd={() => {
              if (dragging()) dragging.set(null);
            }}
            onTouchCancel={() => {
              if (dragging()) dragging.set(null);
            }}
            style={{
              flex: 1,
              minWidth: 0,
              minHeight: 0,
              flexDirection: isRow() ? 'row' : 'column',
            }}
          >
            <View style={{ flex: ratio(), minWidth: 0, minHeight: 0 }}>
              <SplitNodeView
                model={props.model}
                tabId={props.tabId}
                node={() => splitNode().first}
                activeRef={props.activeRef}
                multiPane={props.multiPane}
                zoomed={props.zoomed}
                active={props.active}
                compact={props.compact}
                humanOnly={props.humanOnly}
                canAskAgent={props.canAskAgent}
                openFile={props.openFile}
                askAgent={props.askAgent}
              />
            </View>
            {/* Draggable split divider (1px hairline centered in an 8pt hit target) */}
            <View
              testID={`terminal-split-divider-${splitNode().id}`}
              onPressDown={(e) => {
                const s = splitNode();
                const now = Date.now();
                if (now - lastDividerPress < 340) {
                  lastDividerPress = 0;
                  props.model.updateSplitRatio(props.tabId, s.id, 0.5);
                  return;
                }
                lastDividerPress = now;
                dragging.set({
                  splitId: s.id,
                  direction: s.direction,
                  startPos: s.direction === 'row' ? e.pagePosition.x : e.pagePosition.y,
                  startRatio: s.ratio,
                });
              }}
              style={{
                width: isRow() ? 8 : '100%',
                height: isRow() ? '100%' : 8,
                alignItems: 'center',
                justifyContent: 'center',
                flexShrink: 0,
                cursor: isRow() ? 'col-resize' : 'row-resize',
              }}
            >
              <View
                style={{
                  width: isRow() ? 1 : '100%',
                  height: isRow() ? '100%' : 1,
                  backgroundColor: dragging() ? C.accent : C.line,
                }}
              />
            </View>
            <View style={{ flex: 1 - ratio(), minWidth: 0, minHeight: 0 }}>
              <SplitNodeView
                model={props.model}
                tabId={props.tabId}
                node={() => splitNode().second}
                activeRef={props.activeRef}
                multiPane={props.multiPane}
                zoomed={props.zoomed}
                active={props.active}
                compact={props.compact}
                humanOnly={props.humanOnly}
                canAskAgent={props.canAskAgent}
                openFile={props.openFile}
                askAgent={props.askAgent}
              />
            </View>
          </View>
        );
      })()}
    </If>
  );
}

function PaneLeafView(props: {
  model: TerminalsModel;
  refId: string;
  focused: () => boolean;
  multiPane: () => boolean;
  zoomed: () => boolean;
  active: () => boolean;
  compact?: boolean;
  humanOnly?: () => boolean;
  canAskAgent?: () => boolean;
  openFile?(target: string, cwd: string, line?: number, column?: number): void;
  askAgent?(quote: QuoteRef): void;
}) {
  const paneModel = computed(() => props.model.modelForRef(props.refId));
  const info = () => shellLabel(props.model, props.refId);
  const actions: TerminalPaneActions = {
    fontSize: props.model.fontSize,
    optionAsAlt: props.model.optionAsAlt,
    zoomIn: props.model.zoomIn,
    zoomOut: props.model.zoomOut,
    resetZoom: props.model.resetZoom,
    split: (dir) => {
      props.model.focusPane(props.refId, false);
      void props.model.splitFocused(dir);
    },
    newTab: () => void props.model.start(),
    closePane: () => {
      props.model.requestClosePane(props.refId);
    },
    restartPane: () => void props.model.restartShell(props.refId),
    toggleZoom: () => props.model.toggleZoom(props.refId),
    isMultiPane: props.multiPane,
    isZoomed: props.zoomed,
    moveFocus: (dir) => props.model.moveFocus(dir),
    onFocusPane: () => props.model.focusPane(props.refId, false),
    humanOnly: props.humanOnly,
    canAskAgent: props.canAskAgent,
    openFile: props.openFile,
    askAgent: props.askAgent,
  };

  return (
    <View style={{ flex: 1, minWidth: 0, minHeight: 0, gap: 4 }}>
      <If when={props.multiPane()}>
        <View
          style={{
            height: 22,
            flexDirection: 'row',
            alignItems: 'center',
            paddingHorizontal: 6,
            gap: 6,
            flexShrink: 0,
            opacity: props.focused() ? 1 : 0.72,
          }}
        >
          <View
            style={{
              width: 5,
              height: 5,
              borderRadius: 3,
              backgroundColor: props.focused() ? C.accent : C.line,
            }}
          />
          <Text
            tooltip={textTooltip(() => info().tooltip, 'bottom')}
            style={[
              {
                ...captionTextStyle,
                flex: 1,
                minWidth: 0,
                color: props.focused() ? C.text : C.muted,
                fontWeight: props.focused() ? fontWeights.medium : undefined,
              },
              singleLineText,
            ]}
          >
            {info().label}
          </Text>
          <Button
            accessibilityLabel={tr('Close {name}', { name: info().label })}
            tooltip={textTooltip(
              () => shortcut(tr('Close'), terminalShortcut('closePane', platform.os === 'macos')),
              'bottom',
            )}
            onPress={() => actions.closePane()}
            style={{
              width: 20,
              height: 20,
              borderRadius: radius(4),
              alignItems: 'center',
              justifyContent: 'center',
            }}
            hoverStyle={quietHoverStyle()}
            activeStyle={quietActiveStyle()}
            focusStyle={quietFocusStyle()}
          >
            <Icon name="close" size={11} color={C.muted} />
          </Button>
        </View>
      </If>
      <Each of={paneModel() ? [paneModel()!] : []} key={(m) => m.target.ref}>
        {(item) => (
          <Terminal
            model={item()}
            compact={props.compact}
            back={props.model.clearAgent}
            active={props.active}
            dimmed={() => props.multiPane() && !props.focused() && !props.zoomed()}
            actions={actions}
          />
        )}
      </Each>
    </View>
  );
}

function Directory(props: { path: string }) {
  return (
    <Text
      tooltip={textTooltip(() => props.path)}
      style={[{ ...codeTextStyle, maxWidth: '100%', color: C.muted }, singleLineText]}
    >
      {props.path}
    </Text>
  );
}

function StartTerminal(props: { model: TerminalsModel; iconOnly: boolean }) {
  const model = props.model;
  return (
    <SettingsButton
      onPress={inputAction(model.start, null)}
      disabled={cannotStartTerminal(model)}
      accessibilityLabel={tr('New terminal')}
      label={model.starting() ? tr('Starting shell…') : tr('New terminal')}
      tone={props.iconOnly ? 'quiet' : 'primary'}
      icon="plus"
      iconOnly={props.iconOnly}
    />
  );
}

export function AgentTerminals(props: {
  model: TerminalsModel;
  running: readonly TerminalRow[];
  finished: readonly TerminalRow[];
  open(entry: ResourceUpdate): void;
  openShellInDir?(cwd: string): void;
}) {
  const expanded = signal(false);
  type Item = { kind: 'finished' } | { kind: 'entry'; row: TerminalRow };
  const items = computed<Item[]>(() => [
    ...props.running.map((row) => ({ kind: 'entry' as const, row })),
    ...(props.finished.length > 0 ? [{ kind: 'finished' as const }] : []),
    ...(expanded() ? props.finished.map((row) => ({ kind: 'entry' as const, row })) : []),
  ]);
  return (
    <View style={{ flex: 1, minHeight: 0, gap: 4 }}>
      <If when={!appUpdater.isInstalling() && Boolean(props.model.error()) && items().length > 0}>
        <InlineCallout tone="danger" message={props.model.error()} />
      </If>
      <If
        when={!appUpdater.isInstalling() && Boolean(props.model.error()) && items().length === 0}
        else={
          <>
            <If when={items().length === 0 && !props.model.error()}>
              <Text style={{ ...captionTextStyle, color: C.muted }}>
                {props.model.loading() ? tr('Reading terminals…') : tr('No commands')}
              </Text>
            </If>
            <List
              each={items()}
              keyExtractor={(item) =>
                item.kind === 'entry' ? item.row.value().result.ref : item.kind
              }
              estimatedItemSize={48}
              accessibilityLabel={tr('Agent commands')}
              style={{ flex: 1, minHeight: 0 }}
            >
              {(item) => {
                // NSH <List> reuses cells across kinds; read item() reactively per branch.
                const entry = () => {
                  const current = item();
                  return current.kind === 'entry' ? current.row.value() : null;
                };
                return (
                  <If
                    when={item().kind === 'finished'}
                    else={
                      <If when={entry()}>
                        {(value) => (
                          <AgentTerminalRow
                            entry={value()}
                            open={props.open}
                            openShellInDir={props.openShellInDir}
                          />
                        )}
                      </If>
                    }
                  >
                    <Button
                      accessibilityLabel={tr('Finished commands')}
                      onPress={() => expanded.set(!expanded())}
                      style={{
                        ...controlStyle(),
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 6,
                      }}
                      focusStyle={quietFocusStyle()}
                    >
                      <Icon name={expanded() ? 'down' : 'right'} size={14} color={C.secondary} />
                      <Text style={{ ...captionTextStyle, color: C.text }}>
                        {tr('Finished commands')}
                      </Text>
                    </Button>
                  </If>
                );
              }}
            </List>
          </>
        }
      >
        <RegionEmptyError
          compact
          tone="danger"
          icon="terminal"
          title={props.model.error()}
          retry={inputAction(props.model.refresh, null)}
        />
      </If>
    </View>
  );
}

function AgentTerminalRow(props: {
  entry: ResourceUpdate;
  open(entry: ResourceUpdate): void;
  openShellInDir?(cwd: string): void;
}) {
  const result = () => props.entry.result;
  const title = () => result().cmd || tr('Terminal');
  const cwd = () => result().cwd?.trim() || '';
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 4,
      }}
    >
      <Button
        onPress={inputAction(props.open, props.entry)}
        accessibilityLabel={tr('Open terminal {name}', { name: title() })}
        tooltip={textTooltip(title)}
        style={{
          ...controlStyle(),
          flex: 1,
          minWidth: 0,
          borderRadius: radius(8),
          minHeight: 48,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
        }}
        focusStyle={quietFocusStyle()}
      >
        <Icon name="terminal" size={16} color={C.secondary} />
        <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
          <Text style={[{ ...codeTextStyle, color: C.text }, singleLineText]}>{title()}</Text>
          <Text
            style={{ ...captionTextStyle, color: terminalRunning(props.entry) ? C.text : C.muted }}
          >
            {terminalStatus(result().status)}
          </Text>
        </View>
        <Icon name="right" size={14} color={C.muted} />
      </Button>
      <If when={Boolean(props.openShellInDir && cwd())}>
        <Button
          testID="agent-terminal-open-shell"
          accessibilityLabel={tr('Open shell here')}
          tooltip={textTooltip(() => `${tr('Open shell here')}\n${cwd()}`, 'bottom')}
          onPress={() => props.openShellInDir?.(cwd())}
          style={{
            width: 28,
            height: 28,
            borderRadius: radius(6),
            alignItems: 'center',
            justifyContent: 'center',
            flexShrink: 0,
          }}
          hoverStyle={quietHoverStyle()}
          activeStyle={quietActiveStyle()}
          focusStyle={quietFocusStyle()}
        >
          <Icon name="folderOpen" size={14} color={C.muted} />
        </Button>
      </If>
    </View>
  );
}
