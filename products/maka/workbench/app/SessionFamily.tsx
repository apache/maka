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
  computed,
  effect,
  keymap,
  platform,
  Scroll,
  signal,
  Text,
  View,
  windowSize,
  type JSX,
} from 'nsh';
import { ContextMenu, Menu, Popover } from 'nsh/base';
import type { AgentSession } from '../../../../packages/plugin-sdk/src/index.js';
import { Icon } from './Icon';
import { tr } from './locale';
import { AgentLoader } from './Loading';
import { isDirectSessionAction, SessionMenuItems, type SessionMenuAction } from './SessionMenu';
import { sessionActionTarget, type SessionActionTarget } from './sessionLifecycle';
import { sessionStatusCaption } from './sessionStatus';
import { familySummary, sortFamilySessions, workspaceDifferenceLabel } from './sessionFamilyState';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  Tooltip,
  dropdownMotionConfig,
  lookRadius,
  resolveButtonRecipe,
  resolveFloatingSurfaceStyle,
  resolveMenuDetailTextStyle,
  resolveMenuLabelStyle,
  resolveMenuSeparatorStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveSelectedRowStyle,
  resolveStatusDotColor,
  useResolvedTheme,
} from '@maka-agent/ui';

export type FamilyParent = {
  id: string;
  title: string;
  workspacePath: string;
  hasGrandparent: boolean;
  rootId?: string | null;
};

function FamilyPopover(props: {
  open(): boolean;
  onOpenChange(open: boolean): void;
  align: 'start' | 'end';
  shrink?: boolean;
  trigger: JSX.Element;
  parent?: () => FamilyParent | null;
  items(): readonly AgentSession[];
  currentId?: () => string | null;
  parentWorkspacePath(): string;
  openSession(id: string): void;
  onSessionAction?: (session: SessionActionTarget, action: SessionMenuAction) => void;
  canOpenBeside?: (session: AgentSession) => boolean;
  disabled?: () => boolean;
  visible?: () => boolean;
}) {
  effect(() => {
    if (props.visible && !props.visible() && props.open()) props.onOpenChange(false);
  });
  const ordered = computed(() => sortFamilySessions(props.items()));
  const firstIdleId = computed(() => {
    const list = ordered();
    const idleIndex = list.findIndex((item) => item.activity === 'idle');
    return idleIndex > 0 ? list[idleIndex]!.id : null;
  });
  const openTarget = (id: string) => {
    props.onOpenChange(false);
    props.openSession(id);
  };
  const selectAction = (session: AgentSession, action: SessionMenuAction) => {
    if (!props.onSessionAction) return;
    if (!isDirectSessionAction(action)) props.onOpenChange(false);
    props.onSessionAction(sessionActionTarget(session), action);
  };
  const statusWord = (activity: AgentSession['activity']) => sessionStatusCaption[activity];
  const theme = () => useResolvedTheme();
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const floatingRowFg = (
    role: 'text' | 'secondary' | 'muted' | 'accentText',
    selected: boolean,
  ) => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    const sel = resolveOpaqueLayer(resolveSelectedRowStyle(t, 'floating').backgroundColor, bg);
    const hover = resolveOpaqueLayer(t.surfaces.floating.states.hover, bg);
    const press = resolveOpaqueLayer(t.surfaces.floating.states.press, bg);
    return resolveReadableToneAcross(
      t.surfaces.floating.foregrounds[role],
      selected ? [sel, hover, press] : [bg, hover, press],
      t,
    );
  };
  const floatingMuted = () => {
    const t = theme();
    return resolveReadableToneForeground(
      t.surfaces.floating.foregrounds.muted,
      t.surfaces.floating.background,
      t,
    );
  };
  const prevKey = () => keymap.label('mod+[');
  const nextKey = () => keymap.label('mod+]');

  return (
    <Popover
      open={props.open()}
      onOpenChange={({ open }) => props.onOpenChange(open)}
      placement="bottom"
      align={props.align}
      offset={6}
      margin={8}
      {...dropdownMotionConfig(theme(), 'bottom', props.align ?? 'start')}
      style={props.shrink ? { minWidth: 0, flexShrink: 1 } : undefined}
      popupStyle={{ ...resolveFloatingSurfaceStyle(theme()), width: 336 }}
      trigger={props.trigger}
    >
      <View style={{ gap: 2 }}>
        <If when={Boolean(props.parent?.())}>
          <View>
            <Button
              emphasis="quiet"
              size="sm"
              surface="floating"
              accessibilityLabel={tr('Open parent conversation')}
              onPress={() => {
                const parent = props.parent?.();
                if (parent) openTarget(parent.id);
              }}
              style={{
                paddingHorizontal: 8,
                paddingVertical: 7,
                borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
              }}
            >
              <Icon name="send" size={13} color={floatingRowFg('secondary', false)} />
              <Text
                style={[
                  {
                    ...captionStyle(),
                    color: floatingRowFg('secondary', false),
                    flex: 1,
                    minWidth: 0,
                  },
                  { numberOfLines: 1 },
                ]}
              >
                {props.parent?.()?.title || tr('Untitled conversation')}
              </Text>
              <Text
                style={{
                  ...resolveMenuDetailTextStyle(theme()),
                  color: floatingRowFg('muted', false),
                }}
              >
                {tr('Parent')}
              </Text>
            </Button>
            <View style={resolveMenuSeparatorStyle(theme())} />
          </View>
        </If>
        <If when={!props.parent?.()}>
          <Text style={resolveMenuLabelStyle(theme())}>
            {tr('{count} subagents', { count: ordered().length })}
          </Text>
        </If>
        <Scroll style={{ maxHeight: 360 }}>
          <View style={{ gap: 2 }}>
            <Each of={ordered()} key={(child) => child.id}>
              {(child) => {
                const isCurrent = () => props.currentId?.() === child().id;
                const diffWorkspace = () =>
                  workspaceDifferenceLabel(child().workspace.path, props.parentWorkspacePath());
                const roleName = () => child().appliedRole?.name ?? '';
                const isWaiting = () => child().activity === 'waiting';
                const isWorking = () => child().activity === 'working';
                const hovered = signal(false);
                const focusedWithin = signal(false);
                const contextMenuOpen = signal(false);
                const actionsMenuOpen = signal(false);
                const menuOpen = () => contextMenuOpen() || actionsMenuOpen();
                const hasActions = () => Boolean(props.onSessionAction);
                const actionsDisabled = () => !hasActions() || Boolean(props.disabled?.());
                const actionsShown = () =>
                  hasActions() && (hovered() || focusedWithin() || menuOpen());
                const title = () => child().title || tr('Untitled conversation');
                const rowAccessibilityLabel = () =>
                  [title(), statusWord(child().activity), roleName(), diffWorkspace()]
                    .filter(Boolean)
                    .join(', ');
                const menuItems = () => (
                  <SessionMenuItems
                    session={sessionActionTarget(child())}
                    childrenAvailable
                    besideAvailable={Boolean(props.canOpenBeside?.(child()))}
                    select={(action) => selectAction(child(), action)}
                  />
                );
                return (
                  <View>
                    <If when={firstIdleId() === child().id}>
                      <View style={resolveMenuSeparatorStyle(theme())} />
                    </If>
                    <ContextMenu
                      disabled={actionsDisabled()}
                      offset={4}
                      margin={8}
                      {...dropdownMotionConfig(theme())}
                      popupStyle={resolveFloatingSurfaceStyle(theme())}
                      onOpenChange={({ open }) => contextMenuOpen.set(open)}
                      trigger={
                        <View
                          onMouseEnter={() => hovered.set(true)}
                          onMouseLeave={() => hovered.set(false)}
                          onFocusIn={() => focusedWithin.set(true)}
                          onFocusOut={() => focusedWithin.set(false)}
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
                            ...(isCurrent()
                              ? resolveSelectedRowStyle(theme(), 'floating')
                              : {
                                  backgroundColor:
                                    hovered() || menuOpen()
                                      ? theme().surfaces.floating.states.hover
                                      : 'transparent',
                                }),
                          }}
                        >
                          <Button
                            emphasis="bare"
                            size="sm"
                            surface="floating"
                            accessibilityLabel={rowAccessibilityLabel()}
                            selected={isCurrent()}
                            onPress={() => openTarget(child().id)}
                            style={{
                              flex: 1,
                              minWidth: 0,
                              paddingHorizontal: 8,
                              paddingVertical: 7,
                              borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
                              flexDirection: 'row',
                              alignItems: 'flex-start',
                              gap: 10,
                            }}
                            hoverStyle={{}}
                            activeStyle={{
                              backgroundColor: theme().surfaces.floating.states.press,
                            }}
                          >
                            <View
                              style={{
                                width: 14,
                                height: 18,
                                alignItems: 'center',
                                justifyContent: 'center',
                                flexShrink: 0,
                              }}
                            >
                              <If
                                when={isWorking()}
                                else={
                                  <If
                                    when={isWaiting()}
                                    else={
                                      <View
                                        style={{
                                          width: 6,
                                          height: 6,
                                          borderRadius: 3,
                                          backgroundColor: floatingRowFg('muted', isCurrent()),
                                        }}
                                      />
                                    }
                                  >
                                    <View
                                      style={{
                                        width: 7,
                                        height: 7,
                                        borderRadius: 4,
                                        backgroundColor: resolveStatusDotColor(
                                          theme(),
                                          'accent',
                                          'floating',
                                        ),
                                      }}
                                    />
                                  </If>
                                }
                              >
                                <AgentLoader
                                  state={() => 'working'}
                                  size={13}
                                  surface={() => theme().surfaces.floating.background}
                                  nudgeY={0}
                                />
                              </If>
                            </View>
                            <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                              <Text
                                style={[
                                  {
                                    fontSize: FONT_SIZES.secondary,
                                    lineHeight: 18,
                                    color: floatingRowFg('text', isCurrent()),
                                    fontWeight: isCurrent() ? FONT_WEIGHTS.medium : undefined,
                                  },
                                  { numberOfLines: 1 },
                                ]}
                              >
                                {title()}
                              </Text>
                              <View
                                style={{
                                  flexDirection: 'row',
                                  alignItems: 'center',
                                  gap: 4,
                                  minWidth: 0,
                                }}
                              >
                                <If when={Boolean(roleName())}>
                                  <Text
                                    style={[
                                      {
                                        ...resolveMenuDetailTextStyle(theme()),
                                        color: floatingRowFg('muted', isCurrent()),
                                        flexShrink: 1,
                                      },
                                      { numberOfLines: 1 },
                                    ]}
                                  >
                                    {`${roleName()} ·`}
                                  </Text>
                                </If>
                                <Text
                                  style={{
                                    ...resolveMenuDetailTextStyle(theme()),
                                    color: isWaiting()
                                      ? floatingRowFg('accentText', isCurrent())
                                      : floatingRowFg('muted', isCurrent()),
                                    fontWeight: isWaiting() ? FONT_WEIGHTS.medium : undefined,
                                    flexShrink: 0,
                                  }}
                                >
                                  {statusWord(child().activity)}
                                </Text>
                                <If when={Boolean(diffWorkspace())}>
                                  <Text
                                    style={[
                                      {
                                        ...resolveMenuDetailTextStyle(theme()),
                                        color: floatingRowFg('muted', isCurrent()),
                                        flexShrink: 2,
                                      },
                                      { numberOfLines: 1 },
                                    ]}
                                  >
                                    {`· ${diffWorkspace()}`}
                                  </Text>
                                </If>
                              </View>
                            </View>
                            <If when={isCurrent() && !hasActions()}>
                              <View style={{ alignSelf: 'center', flexShrink: 0 }}>
                                <Icon
                                  name="check"
                                  size={13}
                                  color={floatingRowFg('muted', isCurrent())}
                                />
                              </View>
                            </If>
                          </Button>
                          <If when={hasActions()}>
                            <View
                              style={{
                                width: 28,
                                height: 28,
                                marginRight: 4,
                                alignItems: 'center',
                                justifyContent: 'center',
                                flexShrink: 0,
                              }}
                            >
                              <If when={isCurrent() && !actionsShown()}>
                                <View
                                  style={[
                                    {
                                      position: 'absolute',
                                      top: 0,
                                      right: 0,
                                      bottom: 0,
                                      left: 0,
                                      alignItems: 'center',
                                      justifyContent: 'center',
                                    },
                                    { pointerEvents: 'none' },
                                  ]}
                                >
                                  <Icon
                                    name="check"
                                    size={13}
                                    color={floatingRowFg('muted', isCurrent())}
                                  />
                                </View>
                              </If>
                              <Menu
                                offset={4}
                                margin={8}
                                align="end"
                                {...dropdownMotionConfig(theme(), 'bottom', 'end')}
                                popupStyle={resolveFloatingSurfaceStyle(theme())}
                                onOpenChange={({ open }) => actionsMenuOpen.set(open)}
                                trigger={
                                  <Button
                                    emphasis="quiet"
                                    size="sm"
                                    surface="floating"
                                    accessibilityLabel={tr('Actions for {title}', {
                                      title: title(),
                                    })}
                                    disabled={actionsDisabled()}
                                    style={{
                                      width: 28,
                                      height: 28,
                                      minHeight: 28,
                                      paddingHorizontal: 0,
                                      paddingVertical: 0,
                                      alignItems: 'center',
                                      justifyContent: 'center',
                                      borderRadius: theme().terminal
                                        ? 0
                                        : lookRadius(theme().look, 6),
                                      opacity: actionsShown() ? 1 : 0,
                                    }}
                                    focusStyle={{ opacity: 1 }}
                                  >
                                    <Icon name="more" color={floatingRowFg('muted', isCurrent())} />
                                  </Button>
                                }
                              >
                                {menuItems()}
                              </Menu>
                            </View>
                          </If>
                        </View>
                      }
                    >
                      {menuItems()}
                    </ContextMenu>
                  </View>
                );
              }}
            </Each>
          </View>
        </Scroll>
        <If when={Boolean(props.parent?.()) && ordered().length > 1}>
          <View
            style={{
              marginTop: 4,
              paddingTop: 6,
              paddingBottom: 2,
              paddingHorizontal: 8,
              borderTopWidth: 1,
              borderTopColor: theme().colors.lineSoft,
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
            }}
          >
            <Text style={{ ...resolveMenuDetailTextStyle(theme()), color: floatingMuted() }}>
              {tr('Switch sibling')}
            </Text>
            <Text
              style={{
                fontSize: FONT_SIZES.caption,
                lineHeight: 16,
                color: floatingMuted(),
                fontFamily: 'monospace',
              }}
            >
              {`${prevKey()}  ${nextKey()}`}
            </Text>
          </View>
        </If>
      </View>
    </Popover>
  );
}

/**
 * Compact header status entry for a parent conversation that has subagents.
 * Renders nothing when the conversation has no children.
 */
export function SessionFamilyTrigger(props: {
  children(): readonly AgentSession[];
  activeChildren?: () => readonly AgentSession[];
  totalCount?: () => number | null;
  onOpenChange?: (open: boolean) => void;
  workspacePath(): string;
  openSession(id: string): void;
  onSessionAction?: (session: SessionActionTarget, action: SessionMenuAction) => void;
  canOpenBeside?: (session: AgentSession) => boolean;
  disabled?: () => boolean;
  visible?: () => boolean;
}) {
  const open = signal(false);
  const setOpen = (next: boolean) => {
    open.set(next);
    props.onOpenChange?.(next);
  };
  const stats = () => {
    const activeSource = props.activeChildren ? props.activeChildren() : props.children();
    const base = familySummary(activeSource);
    const total = Math.max(props.totalCount?.() ?? 0, base.total, props.children().length);
    return { total, waiting: base.waiting, working: base.working };
  };
  const popoverItems = () => {
    const full = props.children();
    return full.length > 0 ? full : (props.activeChildren?.() ?? full);
  };
  effect(() => {
    if (stats().total === 0 && open()) setOpen(false);
  });
  const triggerAccessibilityLabel = () => {
    const summary = stats();
    return [
      tr('{count} subagents', { count: summary.total }),
      summary.waiting > 0 ? tr('{count} waiting', { count: summary.waiting }) : '',
      summary.working > 0
        ? `${summary.working}/${summary.total} ${sessionStatusCaption.working}`
        : '',
    ]
      .filter(Boolean)
      .join(', ');
  };

  return (
    <If when={stats().total > 0}>
      <FamilyPopover
        open={open}
        onOpenChange={setOpen}
        align="end"
        items={popoverItems}
        parentWorkspacePath={props.workspacePath}
        openSession={props.openSession}
        onSessionAction={props.onSessionAction}
        canOpenBeside={props.canOpenBeside}
        disabled={props.disabled}
        visible={props.visible}
        trigger={(() => {
          const theme = () => useResolvedTheme();
          const captionStyle = () => ({
            fontSize: FONT_SIZES.secondary,
            lineHeight: theme().terminal ? 16 : 20,
          });
          const triggerFg = (role: 'accentText' | 'secondary' | 'muted') => {
            const t = theme();
            const bg = t.surfaces.panel.background;
            const btn = resolveButtonRecipe(t, {
              emphasis: 'quiet',
              size: 'sm',
              surface: 'panel',
              selected: open(),
            });
            return resolveReadableToneAcross(
              t.surfaces.panel.foregrounds[role],
              [
                resolveOpaqueLayer(btn.backgroundColor, bg),
                resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
                resolveOpaqueLayer(btn.pressBackgroundColor, bg),
              ],
              t,
            );
          };
          return (
            <Button
              emphasis="quiet"
              size="sm"
              surface="panel"
              selected={open()}
              accessibilityLabel={triggerAccessibilityLabel()}
              style={{
                height: 28,
                minHeight: 28,
                paddingHorizontal: 8,
                paddingVertical: 0,
                borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 6,
              }}
            >
              <If when={stats().waiting > 0}>
                <Text
                  style={{
                    ...captionStyle(),
                    color: triggerFg('accentText'),
                    fontWeight: FONT_WEIGHTS.medium,
                    fontVariant: ['tabular-nums'],
                  }}
                >
                  {tr('{count} waiting', { count: stats().waiting })}
                </Text>
              </If>
              <If when={stats().waiting > 0 && stats().working > 0}>
                <Text style={{ ...captionStyle(), color: triggerFg('muted') }}>·</Text>
              </If>
              <If when={stats().working > 0}>
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 5 }}>
                  <AgentLoader
                    state={() => 'working'}
                    size={13}
                    surface={() => theme().surfaces.panel.background}
                    nudgeY={0}
                  />
                  <Text
                    style={{
                      ...captionStyle(),
                      color: triggerFg('secondary'),
                      fontVariant: ['tabular-nums'],
                    }}
                  >
                    {tr('{count} running', { count: stats().working })}
                  </Text>
                </View>
              </If>
              <If when={stats().waiting === 0 && stats().working === 0}>
                <Text
                  style={{
                    ...captionStyle(),
                    color: triggerFg('muted'),
                    fontVariant: ['tabular-nums'],
                  }}
                >
                  {!theme().terminal && windowSize().width < 520
                    ? String(stats().total)
                    : tr('{count} subagents', { count: stats().total })}
                </Text>
              </If>
              <Icon name="down" size={12} color={triggerFg('muted')} />
            </Button>
          );
        })()}
      />
    </If>
  );
}

/**
 * Header breadcrumb for a child conversation: click parent to go back, or click
 * the current child title to open the sibling switcher popover.
 */
export function SessionFamilyBreadcrumb(props: {
  sessionId: string;
  title(): string;
  parent(): FamilyParent;
  siblings(): readonly AgentSession[];
  onOpenChange?: (open: boolean) => void;
  openSession(id: string): void;
  onSessionAction?: (session: SessionActionTarget, action: SessionMenuAction) => void;
  canOpenBeside?: (session: AgentSession) => boolean;
  disabled?: () => boolean;
  visible?: () => boolean;
}) {
  const theme = () => useResolvedTheme();
  const open = signal(false);
  const setOpen = (next: boolean) => {
    open.set(next);
    props.onOpenChange?.(next);
  };
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const crumbFg = (role: 'text' | 'muted', selected = false) => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const btn = resolveButtonRecipe(t, {
      emphasis: 'quiet',
      size: 'sm',
      surface: 'panel',
      selected,
    });
    return resolveReadableToneAcross(
      t.surfaces.panel.foregrounds[role],
      [
        resolveOpaqueLayer(btn.backgroundColor, bg),
        resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
        resolveOpaqueLayer(btn.pressBackgroundColor, bg),
      ],
      t,
    );
  };

  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 2,
        minWidth: 0,
        flexShrink: 1,
      }}
    >
      <If when={props.parent().hasGrandparent && Boolean(props.parent().rootId)}>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2, flexShrink: 0 }}>
          <Button
            emphasis="quiet"
            size="sm"
            surface="panel"
            accessibilityLabel={tr('Open root conversation')}
            tooltip={<Tooltip content={tr('Open root conversation')} />}
            onPress={() => {
              const rootId = props.parent().rootId;
              if (rootId) props.openSession(rootId);
            }}
            style={{
              height: 28,
              minHeight: 28,
              paddingHorizontal: 6,
              paddingVertical: 0,
              borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
              justifyContent: 'center',
            }}
          >
            <Text style={{ ...captionStyle(), color: crumbFg('muted') }}>…</Text>
          </Button>
          <Text style={{ ...captionStyle(), color: theme().surfaces.panel.foregrounds.muted }}>
            /
          </Text>
        </View>
      </If>
      <Button
        emphasis="quiet"
        size="sm"
        surface="panel"
        accessibilityLabel={tr('Open parent conversation')}
        tooltip={<Tooltip content={props.parent().title || tr('Untitled conversation')} />}
        onPress={() => props.openSession(props.parent().id)}
        style={{
          height: 28,
          minHeight: 28,
          paddingHorizontal: 6,
          paddingVertical: 0,
          borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
          flexDirection: 'row',
          alignItems: 'center',
          gap: 3,
          maxWidth: 180,
          minWidth: 0,
          flexShrink: 2,
        }}
      >
        <If when={!props.parent().hasGrandparent}>
          <Icon name="back" size={13} color={crumbFg('muted')} />
        </If>
        <Text
          style={[
            { ...captionStyle(), color: crumbFg('muted'), flexShrink: 1, minWidth: 0 },
            { numberOfLines: 1 },
          ]}
        >
          {props.parent().title || tr('Untitled conversation')}
        </Text>
      </Button>
      <Text
        style={{
          ...captionStyle(),
          color: theme().surfaces.panel.foregrounds.muted,
          paddingHorizontal: 2,
        }}
      >
        /
      </Text>
      <FamilyPopover
        open={open}
        onOpenChange={setOpen}
        align="start"
        shrink
        parent={props.parent}
        items={props.siblings}
        currentId={() => props.sessionId}
        parentWorkspacePath={() => props.parent().workspacePath}
        openSession={props.openSession}
        onSessionAction={props.onSessionAction}
        canOpenBeside={props.canOpenBeside}
        disabled={props.disabled}
        visible={props.visible}
        trigger={
          <Button
            emphasis="quiet"
            size="sm"
            surface="panel"
            selected={open()}
            accessibilityLabel={props.title()}
            style={{
              height: 28,
              minHeight: 28,
              paddingHorizontal: 8,
              paddingVertical: 0,
              borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
              flexDirection: 'row',
              alignItems: 'center',
              gap: 5,
              minWidth: 0,
              flexShrink: 1,
            }}
          >
            <Text
              style={[
                {
                  color: crumbFg('text', open()),
                  fontWeight: FONT_WEIGHTS.medium,
                  minWidth: 0,
                  flexShrink: 1,
                },
                { numberOfLines: 1 },
              ]}
            >
              {props.title()}
            </Text>
            <Icon name="down" size={12} color={crumbFg('muted', open())} />
          </Button>
        }
      />
    </View>
  );
}
