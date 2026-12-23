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
import { SessionMenuItems, type SessionMenuAction } from './SessionMenu';
import { sessionActionTarget, type SessionActionTarget } from './sessionLifecycle';
import { sessionStatusCaption } from './sessionStatus';
import { familySummary, sortFamilySessions, workspaceDifferenceLabel } from './sessionFamilyState';
import {
  Button,
  C,
  captionTextStyle,
  controlHoverStyle,
  dropdownMotionProps,
  floatingStyle,
  PILL,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  selectedRowStyle,
  stateLayer,
  textTooltip,
  fontSizes,
  fontWeights,
  sectionHeaderTextStyle,
  menuDetailTextStyle,
} from './ui';

export type FamilyParent = {
  id: string;
  title: string;
  workspacePath: string;
  hasGrandparent: boolean;
  rootId?: string | null;
};

const isDirectSessionAction = (action: SessionMenuAction) =>
  action === 'pin' || action === 'unpin' || action === 'archive' || action === 'restore';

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
      {...dropdownMotionProps('bottom', props.align ?? 'start')}
      style={props.shrink ? { minWidth: 0, flexShrink: 1 } : undefined}
      popupStyle={{ ...floatingStyle(), width: 336, padding: 6 }}
      trigger={props.trigger}
    >
      <View style={{ gap: 2 }}>
        <If when={Boolean(props.parent?.())}>
          <View>
            <Button
              accessibilityLabel={tr('Open parent conversation')}
              onPress={() => {
                const parent = props.parent?.();
                if (parent) openTarget(parent.id);
              }}
              style={{
                paddingHorizontal: 8,
                paddingVertical: 7,
                borderRadius: radius(7),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
              }}
              hoverStyle={{ backgroundColor: stateLayer('hover') }}
              activeStyle={quietActiveStyle()}
              focusStyle={quietFocusStyle()}
            >
              <Icon name="send" size={13} color={C.secondary} />
              <Text
                style={[
                  { ...captionTextStyle, color: C.secondary, flex: 1, minWidth: 0 },
                  { numberOfLines: 1 },
                ]}
              >
                {props.parent?.()?.title || tr('Untitled conversation')}
              </Text>
              <Text style={{ ...menuDetailTextStyle, color: C.muted }}>{tr('Parent')}</Text>
            </Button>
            <View
              style={{
                height: 1,
                backgroundColor: C.lineSoft,
                marginVertical: 4,
                marginHorizontal: 4,
              }}
            />
          </View>
        </If>
        <If when={!props.parent?.()}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              paddingHorizontal: 8,
              paddingTop: 3,
              paddingBottom: 5,
            }}
          >
            <Text
              style={{
                ...sectionHeaderTextStyle(),
                textTransform: 'uppercase',
              }}
            >
              {tr('{count} subagents', { count: ordered().length })}
            </Text>
          </View>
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
                      <View
                        style={{
                          height: 1,
                          backgroundColor: C.lineSoft,
                          marginTop: 4,
                          marginBottom: 6,
                          marginHorizontal: 4,
                        }}
                      />
                    </If>
                    <ContextMenu
                      disabled={actionsDisabled()}
                      offset={4}
                      margin={8}
                      {...dropdownMotionProps()}
                      popupStyle={floatingStyle()}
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
                            borderRadius: radius(7),
                            ...(isCurrent()
                              ? selectedRowStyle()
                              : {
                                  backgroundColor:
                                    hovered() || menuOpen() ? stateLayer('hover') : 'transparent',
                                }),
                          }}
                        >
                          <Button
                            accessibilityLabel={rowAccessibilityLabel()}
                            selected={isCurrent()}
                            onPress={() => openTarget(child().id)}
                            style={{
                              flex: 1,
                              minWidth: 0,
                              paddingHorizontal: 8,
                              paddingVertical: 7,
                              borderRadius: radius(7),
                              flexDirection: 'row',
                              alignItems: 'flex-start',
                              gap: 10,
                            }}
                            hoverStyle={undefined}
                            activeStyle={quietActiveStyle()}
                            focusStyle={quietFocusStyle()}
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
                                          backgroundColor: C.muted,
                                        }}
                                      />
                                    }
                                  >
                                    <View
                                      style={{
                                        width: 7,
                                        height: 7,
                                        borderRadius: 4,
                                        backgroundColor: C.accent,
                                      }}
                                    />
                                  </If>
                                }
                              >
                                <AgentLoader
                                  state={() => 'working'}
                                  size={13}
                                  surface={() => C.card}
                                  nudgeY={0}
                                />
                              </If>
                            </View>
                            <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                              <Text
                                style={[
                                  {
                                    fontSize: fontSizes.secondary,
                                    lineHeight: 18,
                                    color: C.text,
                                    fontWeight: isCurrent() ? fontWeights.medium : undefined,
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
                                      { ...menuDetailTextStyle, color: C.muted, flexShrink: 1 },
                                      { numberOfLines: 1 },
                                    ]}
                                  >
                                    {`${roleName()} ·`}
                                  </Text>
                                </If>
                                <Text
                                  style={{
                                    ...menuDetailTextStyle,
                                    color: isWaiting() ? C.accentText : C.muted,
                                    fontWeight: isWaiting() ? fontWeights.medium : undefined,
                                    flexShrink: 0,
                                  }}
                                >
                                  {statusWord(child().activity)}
                                </Text>
                                <If when={Boolean(diffWorkspace())}>
                                  <Text
                                    style={[
                                      { ...menuDetailTextStyle, color: C.muted, flexShrink: 2 },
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
                                <Icon name="check" size={13} color={C.muted} />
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
                                  <Icon name="check" size={13} color={C.muted} />
                                </View>
                              </If>
                              <Menu
                                offset={4}
                                margin={8}
                                align="end"
                                {...dropdownMotionProps('bottom', 'end')}
                                popupStyle={floatingStyle()}
                                onOpenChange={({ open }) => actionsMenuOpen.set(open)}
                                trigger={
                                  <Button
                                    accessibilityLabel={tr('Actions for {title}', {
                                      title: title(),
                                    })}
                                    disabled={actionsDisabled()}
                                    style={{
                                      width: 28,
                                      height: 28,
                                      alignItems: 'center',
                                      justifyContent: 'center',
                                      borderRadius: radius(6),
                                      opacity: actionsShown() ? 1 : 0,
                                    }}
                                    focusStyle={{ opacity: 1 }}
                                  >
                                    <Icon name="more" color={C.muted} />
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
              borderTopColor: C.lineSoft,
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
            }}
          >
            <Text style={{ ...menuDetailTextStyle, color: C.muted }}>{tr('Switch sibling')}</Text>
            <Text
              style={{
                fontSize: fontSizes.caption,
                lineHeight: 16,
                color: C.muted,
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
        trigger={
          <Button
            accessibilityLabel={triggerAccessibilityLabel()}
            style={{
              height: 28,
              minHeight: 28,
              paddingHorizontal: 8,
              borderRadius: radius(PILL),
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              backgroundColor: open() ? stateLayer('selected') : 'transparent',
            }}
            hoverStyle={quietHoverStyle()}
            activeStyle={quietActiveStyle()}
            focusStyle={quietFocusStyle()}
          >
            <If when={stats().waiting > 0}>
              <Text
                style={{
                  ...captionTextStyle,
                  color: C.accentText,
                  fontWeight: fontWeights.medium,
                }}
              >
                {tr('{count} waiting', { count: stats().waiting })}
              </Text>
            </If>
            <If when={stats().waiting > 0 && stats().working > 0}>
              <Text style={{ ...captionTextStyle, color: C.muted }}>·</Text>
            </If>
            <If when={stats().working > 0}>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 5 }}>
                <AgentLoader state={() => 'working'} size={13} surface={() => C.card} nudgeY={0} />
                <Text style={{ ...captionTextStyle, color: C.secondary }}>
                  {tr('{count} running', { count: stats().working })}
                </Text>
              </View>
            </If>
            <If when={stats().waiting === 0 && stats().working === 0}>
              <Text style={{ ...captionTextStyle, color: C.muted }}>
                {platform.idiom !== 'terminal' && windowSize().width < 520
                  ? String(stats().total)
                  : tr('{count} subagents', { count: stats().total })}
              </Text>
            </If>
            <Icon name="down" size={12} color={C.muted} />
          </Button>
        }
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
  const open = signal(false);
  const setOpen = (next: boolean) => {
    open.set(next);
    props.onOpenChange?.(next);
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
            accessibilityLabel={tr('Open root conversation')}
            tooltip={textTooltip(() => tr('Open root conversation'))}
            onPress={() => {
              const rootId = props.parent().rootId;
              if (rootId) props.openSession(rootId);
            }}
            style={{
              height: 28,
              minHeight: 28,
              paddingHorizontal: 6,
              borderRadius: radius(PILL),
              justifyContent: 'center',
            }}
            hoverStyle={quietHoverStyle()}
            activeStyle={quietActiveStyle()}
            focusStyle={quietFocusStyle()}
          >
            <Text style={{ ...captionTextStyle, color: C.muted }}>…</Text>
          </Button>
          <Text style={{ ...captionTextStyle, color: C.muted }}>/</Text>
        </View>
      </If>
      <Button
        accessibilityLabel={tr('Open parent conversation')}
        tooltip={textTooltip(() => props.parent().title || tr('Untitled conversation'))}
        onPress={() => props.openSession(props.parent().id)}
        style={{
          height: 28,
          minHeight: 28,
          paddingHorizontal: 6,
          borderRadius: radius(PILL),
          flexDirection: 'row',
          alignItems: 'center',
          gap: 3,
          maxWidth: 180,
          minWidth: 0,
          flexShrink: 2,
        }}
        hoverStyle={quietHoverStyle()}
        activeStyle={quietActiveStyle()}
        focusStyle={quietFocusStyle()}
      >
        <If when={!props.parent().hasGrandparent}>
          <Icon name="back" size={13} color={C.muted} />
        </If>
        <Text
          style={[
            { ...captionTextStyle, color: C.muted, flexShrink: 1, minWidth: 0 },
            { numberOfLines: 1 },
          ]}
        >
          {props.parent().title || tr('Untitled conversation')}
        </Text>
      </Button>
      <Text style={{ ...captionTextStyle, color: C.muted, paddingHorizontal: 2 }}>/</Text>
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
            accessibilityLabel={props.title()}
            style={{
              height: 28,
              minHeight: 28,
              paddingHorizontal: 8,
              borderRadius: radius(PILL),
              flexDirection: 'row',
              alignItems: 'center',
              gap: 5,
              minWidth: 0,
              flexShrink: 1,
              backgroundColor: open() ? stateLayer('selected') : 'transparent',
            }}
            hoverStyle={quietHoverStyle()}
            activeStyle={quietActiveStyle()}
            focusStyle={quietFocusStyle()}
          >
            <Text
              style={[
                { color: C.text, fontWeight: fontWeights.medium, minWidth: 0, flexShrink: 1 },
                { numberOfLines: 1 },
              ]}
            >
              {props.title()}
            </Text>
            <Icon name="down" size={12} color={C.muted} />
          </Button>
        }
      />
    </View>
  );
}
