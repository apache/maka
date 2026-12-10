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
  Scroll,
  Text,
  untracked,
  View,
  platform,
  reduceMotion,
  signal,
  type JSX,
} from 'nsh';
import { ContextMenu, Input, Menu, Tab, Tabs } from 'nsh/base';
import { inlineTitleBar, topChromeBar } from './chrome';
import type { UiHost } from '../../../../packages/plugin-sdk/src/workbench.js';
import { createHost, HostProvider, type Host } from './host';
import { Icon } from './Icon';
import { InteractionAction } from './InteractionComposer';
import { LoadingIndicator } from './Loading';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { HeroMark } from './QuickBar';
import { tr } from './locale';
import type { RootCatalog } from './rootCatalog';
import { scopeRoot, type ConnectRoot } from './rootClient';
import {
  sessionKey,
  checkoutKey,
  checkoutPath,
  shouldAutoLoadMore,
  toggleCollapsedGroup,
  type ProjectCheckout,
  type RootInfo,
  type ScopedCatalogRow,
  type ScopedSessionRef,
} from './scopedRoots';
import { SessionActions } from './SessionActions';
import {
  performSessionAction,
  sessionActionTarget,
  unwrapControlReceipt,
  type SessionAction,
  type SessionActionTarget,
} from './sessionLifecycle';
import { SessionMenuItems, type SessionMenuAction } from './SessionMenu';
import { sessionStatusCaption } from './sessionStatus';
import {
  formatSidebarRelativeTime,
  isValidRelativeTimestamp,
  nextMinuteTickDelay,
} from './sidebarRelativeTime';
import { errorText, renderText } from './text';
import { toast } from './toastStore';
import { holdSidebarHover } from './Workbench';
import {
  Button,
  C,
  compact,
  controlDisabledStyle,
  controlFocusStyle,
  controlHoverStyle,
  floatingStyle,
  fontSizes,
  fontWeights,
  IconButton,
  ink,
  inputBorderRadius,
  isTouchIdiom,
  inputTextStyle,
  isDark,
  lineWidth,
  menuDetailTextStyle,
  PILL,
  quietFocusStyle,
  radius,
  raisedControlStyle,
  sectionHeaderTextStyle,
  selectedRowStyle,
  SidebarTitleRow,
  stateLayer,
  textTooltip,
  titleTextStyle,
} from './ui';

function shortPath(path: string): string {
  const trimmed = path.replace(/[\/]+$/u, '');
  const parts = trimmed.split(/[\/]/u).filter(Boolean);
  return parts.length > 0 ? parts[parts.length - 1]! : path;
}

export function SidebarNavRow(props: {
  icon: Parameters<typeof Icon>[0]['name'];
  label: string;
  accessibilityLabel?: string;
  selected?: boolean;
  disabled?: boolean;
  onPress(): void;
}) {
  const terminal = platform.idiom === 'terminal';
  return (
    <Button
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      selected={props.selected}
      disabled={props.disabled}
      onPress={props.onPress}
      style={{
        height: 32,
        paddingHorizontal: 8,
        borderRadius: radius(8),
        flexDirection: 'row',
        alignItems: 'center',
        justifyContent: 'flex-start',
        gap: 8,
        backgroundColor: 'transparent',
        ...(props.selected ? selectedRowStyle() : {}),
      }}
      hoverStyle={{ backgroundColor: stateLayer(props.selected ? 'selected' : 'quiet') }}
      activeStyle={{ backgroundColor: stateLayer('press') }}
      focusStyle={quietFocusStyle()}
      disabledStyle={controlDisabledStyle}
    >
      <Icon
        name={props.icon}
        size={16}
        color={props.selected ? C.text : C.secondary}
        filled={props.selected}
      />
      <Text
        style={[
          {
            fontSize: fontSizes.body,
            lineHeight: 20,
            fontWeight: props.selected ? fontWeights.medium : fontWeights.regular,
            color: props.selected || terminal ? C.text : C.secondary,
            flex: 1,
            minWidth: 0,
          },
          { numberOfLines: 1 },
        ]}
      >
        {props.label}
      </Text>
    </Button>
  );
}

function FilterSwitch(props: {
  value: 'all' | 'needs_you';
  onChange(value: 'all' | 'needs_you'): void;
}) {
  const trackBg = () =>
    platform.idiom === 'terminal' ? (isDark() ? C.surface : C.raised) : ink(0.055);
  const options = (): readonly { value: 'all' | 'needs_you'; label: string }[] => [
    { value: 'all', label: tr('All') },
    { value: 'needs_you', label: tr('Needs you') },
  ];
  return (
    <Tabs
      orientation="horizontal"
      accessibilityLabel={tr('Filter conversations')}
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        flexShrink: 0,
        minHeight: isTouchIdiom() ? 32 : 24,
        padding: 2,
        gap: 2,
        borderRadius: radius(PILL),
        backgroundColor: trackBg(),
      }}
      indicatorStyle={{
        top: 2,
        bottom: 2,
        borderRadius: radius(PILL),
        ...raisedControlStyle(),
      }}
    >
      <Each of={options()} key={(option) => option.value}>
        {(option) => {
          const selected = () => props.value === option().value;
          return (
            <Tab
              selected={selected()}
              onPress={() => props.onChange(option().value)}
              style={{
                minHeight: isTouchIdiom() ? 28 : 20,
                paddingHorizontal: isTouchIdiom() ? 10 : 8,
                paddingVertical: isTouchIdiom() ? 4 : 2,
                borderRadius: radius(PILL),
                flexShrink: 0,
                justifyContent: 'center',
                alignItems: 'center',
                transitionProperty: 'background-color',
                transitionDuration: reduceMotion() ? 0 : 120,
                transitionTimingFunction: 'ease-out',
              }}
              hoverStyle={{ backgroundColor: selected() ? 'transparent' : stateLayer('hover') }}
              activeStyle={{
                backgroundColor: selected() ? 'transparent' : stateLayer('press'),
                opacity: 0.72,
              }}
              focusVisibleStyle={quietFocusStyle()}
            >
              <Text
                style={[
                  {
                    ...menuDetailTextStyle,
                    fontWeight: fontWeights.medium,
                    color: selected() ? C.text : C.secondary,
                  },
                  { numberOfLines: 1 },
                ]}
              >
                {option().label}
              </Text>
            </Tab>
          );
        }}
      </Each>
    </Tabs>
  );
}

type PendingRootSessionAction = {
  ref: ScopedSessionRef;
  session: SessionActionTarget;
  action: SessionMenuAction;
  host: Host;
};

export function RootSidebar(props: {
  catalog: RootCatalog;
  roots(): RootInfo[];
  selected(): ScopedSessionRef | null;
  target(): RootInfo | undefined;
  targetRootId(): string | undefined;
  checkout(): ProjectCheckout | null;
  choose(rootId: string, checkout?: ProjectCheckout): void;
  open(ref: ScopedSessionRef): void;
  newConversation(): void;
  creating(): boolean;
  retryCreation(): boolean;
  connect?(): void;
  configureServer(): void;
  searchServer(): void;
  offline(root: RootInfo): void;
  openRooms(root: RootInfo): void;
  onSessionRemoved?(ref: ScopedSessionRef): void;
  local(): void;
  toggle(): void;
  dialog?: boolean;
  pin?: (() => void) | undefined;
  hover?: ((entered: boolean) => void) | undefined;
}) {
  let alive = true;
  const collapsed = signal<Set<string>>(new Set());
  const actions = signal<PendingRootSessionAction | null>(null);
  const relativeTimeNow = signal(Date.now());
  const scrollMetrics = signal({
    offsetY: 0,
    contentHeight: 0,
    viewportHeight: 0,
    measuredVisibleItems: -1,
  });
  let relativeTick: ReturnType<typeof setTimeout> | null = null;
  const scheduleRelativeTick = () => {
    if (!alive) return;
    relativeTick = setTimeout(() => {
      if (!alive) return;
      relativeTimeNow.set(Date.now());
      scheduleRelativeTick();
    }, nextMinuteTickDelay(Date.now()));
  };
  scheduleRelativeTick();
  cleanup(() => {
    alive = false;
    if (relativeTick) clearTimeout(relativeTick);
  });

  const toggleGroup = (key: string) => collapsed.set(toggleCollapsedGroup(collapsed(), key));

  const machine = (rootId: string) =>
    props.roots().find((root) => root.rootId === rootId)?.name ?? rootId;

  const isRootConnected = (rootId: string) =>
    props.roots().some((root) => root.rootId === rootId && root.connected);

  const canCreate = () =>
    !props.creating() &&
    Boolean(props.target()?.connected && props.target()?.endpoints.includes('agent'));

  let actionIntent = 0;
  const invalidateActionIntent = () => {
    actionIntent += 1;
  };
  cleanup(invalidateActionIntent);

  const openSessionAction = (row: ScopedCatalogRow, action: SessionMenuAction) => {
    if (!alive || row.mirrored || !isRootConnected(row.ref.rootId)) return;
    const intent = ++actionIntent;
    void Promise.resolve(scopeRoot(row.ref.rootId))
      .then((scopedApplication) => {
        if (!alive || intent !== actionIntent || !isRootConnected(row.ref.rootId)) return;
        const scoped = createHost(scopedApplication as unknown as UiHost);
        actions.set({
          ref: row.ref,
          session: sessionActionTarget(row.session),
          action,
          host: scoped,
        });
      })
      .catch((cause) => {
        if (!alive || intent !== actionIntent) return;
        toast.show({
          id: 'workbench.root-session-action-error',
          tone: 'danger',
          message: renderText(errorText(cause, 'Could not open the conversation.')),
        });
      });
  };

  const runSessionAction = async (target: PendingRootSessionAction, action: SessionAction) => {
    const result = await performSessionAction(
      async (method, input) =>
        unwrapControlReceipt(method, (await target.host.control(method, input)).reply),
      action,
    );
    props.catalog.refresh();
    if (result.kind === 'forked') {
      props.open({
        rootId: target.ref.rootId,
        sessionId: result.session.id,
        kind: result.session.kind === 'room' ? 'room' : 'agent',
      });
    } else if (result.kind === 'removed') {
      props.onSessionRemoved?.(target.ref);
    }
  };

  const visibleRenderedItems = () => {
    if (props.catalog.filter() !== 'all') return props.catalog.merged().rows.length;
    const collapsedSet = collapsed();
    let count = 0;
    for (const group of props.catalog.groups()) {
      count += 1;
      if (!collapsedSet.has(group.key)) count += group.sessions.length;
    }
    return count;
  };

  // Automatically fetch the next page when scrolled near the bottom or when visible rows do not
  // yet fill the sidebar viewport, driven by visible-row progress rather than unbounded loops.
  let lastAutoLoadedRows = -1;
  let lastAutoLoadScrollY = -1;
  let lastAutoLoadGroupCount = -1;
  effect(() => {
    const merged = props.catalog.merged();
    const groups = props.catalog.groups();
    const collapsedSet = collapsed();
    const visibleItems = visibleRenderedItems();
    const { offsetY, contentHeight, viewportHeight, measuredVisibleItems } = scrollMetrics();
    if (!merged.hasMore || merged.loading || merged.waitingFor !== null) return;
    // Wait for layout to measure the currently rendered rows before evaluating scroll extent;
    // otherwise newly mounted pages are judged against the previous stale contentHeight.
    if (measuredVisibleItems !== visibleItems) return;
    if (!shouldAutoLoadMore(offsetY, contentHeight, viewportHeight)) {
      lastAutoLoadedRows = -1;
      return;
    }
    const allCollapsed = groups.length > 0 && groups.every((group) => collapsedSet.has(group.key));
    const scrolledFurther = offsetY > lastAutoLoadScrollY + 4;
    const discoveredNewGroup = groups.length > lastAutoLoadGroupCount;
    // Prevent an underfilled, all-collapsed sidebar from eagerly draining every remote page
    // when no new project groups are appearing and the user has not scrolled further.
    if (allCollapsed && !scrolledFurther && !discoveredNewGroup && lastAutoLoadedRows >= 0) {
      return;
    }
    if (merged.rows.length === lastAutoLoadedRows && !scrolledFurther) return;
    lastAutoLoadedRows = merged.rows.length;
    lastAutoLoadScrollY = offsetY;
    lastAutoLoadGroupCount = groups.length;
    props.catalog.more();
  });

  const sessionRow = (item: () => ScopedCatalogRow, inGroup: boolean): JSX.Element => {
    const hovered = signal(false);
    const focusedWithin = signal(false);
    const menuOpen = signal(false);
    holdSidebarHover(menuOpen);
    const isSelected = () =>
      sessionKey(item().ref) === (props.selected() && sessionKey(props.selected()!));
    const canAct = () => !item().mirrored && isRootConnected(item().ref.rootId);
    const working = () =>
      item().session.activity === 'working' || Boolean(item().session.hasActiveChildren);
    const waiting = () => item().session.activity === 'waiting';
    const unread = () => Boolean(item().session.hasUnread);
    const updatedAt = () => item().session.updatedAt;
    const actionsShown = () =>
      canAct() &&
      (platform.idiom === 'terminal' ||
        isTouchIdiom() ||
        hovered() ||
        focusedWithin() ||
        menuOpen() ||
        isSelected() ||
        (actions()?.ref.rootId === item().ref.rootId &&
          actions()?.session.id === item().session.id));
    const lane = () =>
      working()
        ? 'working'
        : waiting() || unread()
          ? 'unread'
          : isValidRelativeTimestamp(updatedAt())
            ? 'time'
            : null;
    const meta = () => {
      const multiComputer = props.roots().length > 1;
      const host = machine(item().ref.rootId);
      if (inGroup) return multiComputer ? host : '';
      const path = shortPath(checkoutPath(item().session));
      if (!multiComputer) return path;
      return path ? `${host} · ${path}` : host;
    };
    const menuItems = () => (
      <SessionMenuItems
        session={sessionActionTarget(item().session)}
        select={(action) => openSessionAction(item(), action)}
      />
    );
    const rowContent = (
      <View
        onMouseEnter={() => hovered.set(true)}
        onMouseLeave={() => hovered.set(false)}
        onFocusIn={() => focusedWithin.set(true)}
        onFocusOut={() => focusedWithin.set(false)}
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          minHeight: 34,
          borderRadius: radius(8),
          backgroundColor: 'transparent',
          ...(isSelected()
            ? selectedRowStyle()
            : hovered()
              ? { backgroundColor: stateLayer('quiet') }
              : {}),
        }}
      >
        <Button
          selected={isSelected()}
          accessibilityLabel={tr('{title} on {computer}', {
            title: item().session.title || tr('Untitled conversation'),
            computer: machine(item().ref.rootId),
          })}
          onPress={() => {
            invalidateActionIntent();
            props.open(item().ref);
          }}
          style={{
            flex: 1,
            minWidth: 0,
            minHeight: 34,
            paddingLeft: inGroup ? 28 : 8,
            paddingRight: actionsShown() ? 4 : lane() !== null ? 44 : 8,
            paddingVertical: 4,
            borderRadius: radius(8),
            alignItems: 'stretch',
            justifyContent: 'center',
            gap: 2,
          }}
          hoverStyle={undefined}
          activeStyle={{ backgroundColor: stateLayer('press') }}
          focusStyle={quietFocusStyle()}
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <If when={item().session.pinned}>
              <Icon name="pin" size={12} color={C.secondary} />
            </If>
            <Text
              style={[
                {
                  fontSize: fontSizes.body,
                  lineHeight: 20,
                  fontWeight: isSelected() ? fontWeights.medium : fontWeights.regular,
                  color: C.text,
                  flex: 1,
                  minWidth: 0,
                },
                { numberOfLines: 1 },
              ]}
            >
              {item().session.title || tr('Untitled conversation')}
            </Text>
            <If
              when={
                isTouchIdiom() && actionsShown() && (lane() === 'working' || lane() === 'unread')
              }
            >
              <View
                style={{ width: 16, alignItems: 'center', justifyContent: 'center', flexShrink: 0 }}
              >
                <If
                  when={lane() === 'working'}
                  else={
                    <View
                      style={{
                        width: 6,
                        height: 6,
                        borderRadius: 3,
                        backgroundColor: C.accent,
                      }}
                    />
                  }
                >
                  <LoadingIndicator size={12} label={sessionStatusCaption.working} />
                </If>
              </View>
            </If>
          </View>
          <If when={Boolean(meta())}>
            <Text
              style={[
                {
                  fontSize: fontSizes.small,
                  lineHeight: 16,
                  color: C.muted,
                },
                { numberOfLines: 1 },
              ]}
            >
              {meta()}
            </Text>
          </If>
        </Button>
        <If when={platform.idiom !== 'terminal' && lane() !== null && !actionsShown()}>
          <If
            when={lane() === 'time'}
            else={
              <View
                style={[
                  {
                    position: 'absolute',
                    right: 8,
                    top: 0,
                    bottom: 0,
                    width: 16,
                    alignItems: 'center',
                    justifyContent: 'center',
                  },
                  { pointerEvents: 'none' },
                ]}
              >
                <If
                  when={lane() === 'working'}
                  else={
                    <View
                      style={{
                        width: 6,
                        height: 6,
                        borderRadius: 3,
                        backgroundColor: C.accent,
                      }}
                    />
                  }
                >
                  <LoadingIndicator size={12} label={sessionStatusCaption.working} />
                </If>
              </View>
            }
          >
            <View
              accessibilityElementsHidden
              style={[
                {
                  position: 'absolute',
                  right: 8,
                  top: 0,
                  bottom: 0,
                  justifyContent: 'center',
                },
                { pointerEvents: 'none' },
              ]}
            >
              <Text
                style={[
                  {
                    ...menuDetailTextStyle,
                    color: C.muted,
                    textAlign: 'right',
                    fontVariant: ['tabular-nums'],
                  },
                  { numberOfLines: 1 },
                ]}
              >
                {formatSidebarRelativeTime(updatedAt(), relativeTimeNow(), tr('now'))}
              </Text>
            </View>
          </If>
        </If>
        <If when={canAct()}>
          <Menu
            offset={4}
            margin={8}
            align="end"
            popupStyle={floatingStyle()}
            onOpenChange={({ open }) => menuOpen.set(open)}
            trigger={
              <Button
                accessibilityLabel={tr('Actions for {title}', {
                  title: item().session.title || tr('Untitled conversation'),
                })}
                style={{
                  width: 32,
                  height: 32,
                  alignItems: 'center',
                  justifyContent: 'center',
                  borderRadius: radius(8),
                  opacity: actionsShown() ? 1 : 0,
                }}
                focusStyle={controlFocusStyle()}
              >
                <Icon name="more" size={16} color={C.muted} />
              </Button>
            }
          >
            {menuItems}
          </Menu>
        </If>
      </View>
    );
    return (
      <ContextMenu
        disabled={!canAct()}
        offset={4}
        margin={8}
        popupStyle={floatingStyle()}
        onOpenChange={({ open }) => menuOpen.set(open)}
        trigger={rowContent}
      >
        {menuItems}
      </ContextMenu>
    );
  };

  return (
    <View
      style={{
        flex: 1,
        minHeight: 0,
        paddingHorizontal: 8,
        paddingTop: topChromeBar && !props.dialog ? 4 : 0,
        paddingBottom: 8,
      }}
    >
      <If when={inlineTitleBar && !props.dialog}>
        <SidebarTitleRow toggle={props.toggle} pin={props.pin} hover={props.hover} />
      </If>

      <View style={{ gap: 2 }}>
        <If
          when={
            props.roots().some((root) => root.kind === 'local') ||
            (platform.idiom === 'terminal' && !props.dialog)
          }
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
            <If when={props.roots().some((root) => root.kind === 'local')}>
              <View style={{ flex: 1, minWidth: 0 }}>
                <SidebarNavRow icon="back" label={tr('This computer')} onPress={props.local} />
              </View>
            </If>
            <If when={platform.idiom === 'terminal' && !props.dialog}>
              <IconButton
                compact
                icon="sidebarCollapse"
                label={tr('Hide sidebar')}
                onPress={props.toggle}
              />
            </If>
          </View>
        </If>
        <SidebarNavRow
          icon="squarePen"
          label={props.retryCreation() ? tr('Retry') : tr('New conversation')}
          disabled={!canCreate()}
          onPress={props.newConversation}
        />
        <If when={props.roots().some((root) => root.mirrored)}>
          <SidebarNavRow icon="search" label={tr('Search')} onPress={props.searchServer} />
        </If>
      </View>

      <Scroll
        style={{ flex: 1, minHeight: 0, marginTop: 8 }}
        onLayout={({ bounds: frame }) =>
          scrollMetrics.update((prev) =>
            prev.viewportHeight === frame.size.height
              ? prev
              : {
                  ...prev,
                  viewportHeight: frame.size.height,
                },
          )
        }
        onScroll={(event) => {
          const measuredVisibleItems = untracked(visibleRenderedItems);
          scrollMetrics.update((prev) =>
            prev.offsetY === event.offset.y &&
            prev.contentHeight === event.contentSize.height &&
            prev.viewportHeight === event.size.height &&
            prev.measuredVisibleItems === measuredVisibleItems
              ? prev
              : {
                  offsetY: event.offset.y,
                  contentHeight: event.contentSize.height,
                  viewportHeight: event.size.height,
                  measuredVisibleItems,
                },
          );
        }}
      >
        <View
          onLayout={({ bounds: frame }) => {
            const measuredVisibleItems = untracked(visibleRenderedItems);
            scrollMetrics.update((prev) =>
              prev.contentHeight === frame.size.height &&
              prev.measuredVisibleItems === measuredVisibleItems
                ? prev
                : {
                    ...prev,
                    contentHeight: frame.size.height,
                    measuredVisibleItems,
                  },
            );
          }}
          style={{ gap: 4, paddingBottom: 8 }}
        >
          <View
            style={{
              minHeight: 28,
              justifyContent: 'center',
              paddingHorizontal: 8,
            }}
          >
            <Text role="header" style={[sectionHeaderTextStyle(), { numberOfLines: 1 }]}>
              {tr('Computers')}
            </Text>
          </View>
          <View style={{ gap: 2 }}>
            <Each
              of={props
                .roots()
                .filter(
                  (root) =>
                    root.kind === 'local' ||
                    !root.connected ||
                    root.endpoints.includes('agent') ||
                    root.mirrored,
                )}
              key={(root) => root.rootId}
            >
              {(root) => {
                const hovered = signal(false);
                const focusedWithin = signal(false);
                const selected = () => props.target()?.rootId === root().rootId;
                const canRooms = () =>
                  (root().kind === 'remote' || root().kind === 'wsl') &&
                  root().connected &&
                  root().endpoints.includes('agent');
                const roomsVisible = () =>
                  platform.idiom === 'terminal' || isTouchIdiom() || hovered() || focusedWithin();
                const reconnecting = () => !root().connected && root().state === 'reconnecting';
                const connecting = () => !root().connected && root().connecting;
                const pathLabel = () => {
                  const r = root();
                  if (!r.connected || r.kind !== 'remote' || r.rttMs == null) return null;
                  const mode = r.state === 'relay' ? tr('Relay') : tr('Direct');
                  return `${mode} · ${r.rttMs} ms`;
                };
                const status = () =>
                  root().connected
                    ? (pathLabel() ?? tr('Connected'))
                    : reconnecting()
                      ? tr('Reconnecting…')
                      : connecting()
                        ? tr('Connecting…')
                        : tr('Offline');
                const statusDescription = () => {
                  const r = root();
                  if (r.connected) return status();
                  return r.lastError ? `${status()} · ${r.lastError}` : undefined;
                };
                return (
                  <View
                    onMouseEnter={() => hovered.set(true)}
                    onMouseLeave={() => hovered.set(false)}
                    onFocusIn={() => focusedWithin.set(true)}
                    onFocusOut={() => focusedWithin.set(false)}
                    style={{
                      height: 32,
                      flexDirection: 'row',
                      alignItems: 'center',
                      borderRadius: radius(8),
                      backgroundColor: 'transparent',
                      ...(selected()
                        ? selectedRowStyle()
                        : hovered()
                          ? { backgroundColor: stateLayer('quiet') }
                          : {}),
                    }}
                  >
                    <Button
                      selected={selected()}
                      accessibilityLabel={
                        root().connected ? root().name : `${root().name} · ${status()}`
                      }
                      accessibilityDescription={statusDescription()}
                      onPress={() => {
                        if (!root().connected && root().mirrored && !connecting())
                          props.offline(root());
                        else props.choose(root().rootId);
                      }}
                      style={{
                        height: 32,
                        flex: 1,
                        minWidth: 0,
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'flex-start',
                        gap: 8,
                        paddingLeft: 8,
                        paddingRight: canRooms() ? 4 : 8,
                        borderRadius: radius(8),
                      }}
                      hoverStyle={undefined}
                      activeStyle={{ backgroundColor: stateLayer('press') }}
                      focusStyle={quietFocusStyle()}
                    >
                      <View
                        style={{
                          width: 16,
                          height: 16,
                          alignItems: 'center',
                          justifyContent: 'center',
                          flexShrink: 0,
                        }}
                      >
                        <If when={!connecting()}>
                          <View
                            style={{
                              width: 6,
                              height: 6,
                              borderRadius: 3,
                              backgroundColor: root().connected
                                ? C.success
                                : root().mirrored
                                  ? C.warning
                                  : C.muted,
                            }}
                          />
                        </If>
                      </View>
                      <Text
                        style={[
                          {
                            fontSize: fontSizes.body,
                            lineHeight: 20,
                            fontWeight: selected() ? fontWeights.medium : fontWeights.regular,
                            color: root().connected || root().mirrored ? C.text : C.muted,
                            flex: 1,
                            minWidth: 0,
                          },
                          { numberOfLines: 1 },
                        ]}
                      >
                        {root().name}
                      </Text>
                      <If when={!root().connected || pathLabel() !== null}>
                        <Text
                          style={[
                            {
                              fontSize: fontSizes.small,
                              lineHeight: 16,
                              color:
                                !root().connected && !connecting() && root().mirrored
                                  ? C.warning
                                  : C.muted,
                              flexShrink: 0,
                            },
                            { numberOfLines: 1 },
                          ]}
                        >
                          {root().connected
                            ? pathLabel()
                            : reconnecting()
                              ? tr('Reconnecting…')
                              : connecting()
                                ? tr('Connecting…')
                                : tr('Offline')}
                        </Text>
                      </If>
                    </Button>
                    <If when={canRooms()}>
                      <View
                        style={{
                          width: 24,
                          height: 24,
                          marginRight: 4,
                          flexShrink: 0,
                          opacity: roomsVisible() ? 1 : 0,
                        }}
                      >
                        <IconButton
                          compact
                          icon="rooms"
                          label={tr('{title} on {computer}', {
                            title: tr('Rooms'),
                            computer: root().name,
                          })}
                          onPress={() => props.openRooms(root())}
                        />
                      </View>
                    </If>
                  </View>
                );
              }}
            </Each>
          </View>

          <If when={props.targetRootId() && !props.target()}>
            <Text
              style={[
                {
                  fontSize: fontSizes.small,
                  lineHeight: 16,
                  color: C.warning,
                  paddingHorizontal: 8,
                  paddingVertical: 2,
                },
                { numberOfLines: 1 },
              ]}
            >
              {props.targetRootId()} · {tr('Offline')}
            </Text>
          </If>

          <If when={props.checkout()}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
                paddingHorizontal: 8,
                paddingVertical: 4,
              }}
            >
              <Icon name="folder" size={16} color={C.muted} />
              <Text
                style={[
                  {
                    fontSize: fontSizes.small,
                    lineHeight: 16,
                    color: C.muted,
                    flex: 1,
                    minWidth: 0,
                  },
                  { numberOfLines: 1 },
                ]}
              >
                {props.checkout()!.path}
              </Text>
            </View>
          </If>

          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              minHeight: 32,
              marginTop: 8,
              gap: 4,
            }}
          >
            <Text
              role="header"
              style={[
                {
                  ...sectionHeaderTextStyle(),
                  flex: 1,
                  minWidth: 0,
                  paddingLeft: 8,
                },
                { numberOfLines: 1 },
              ]}
            >
              {tr('Conversations')}
            </Text>
            <FilterSwitch
              value={props.catalog.filter() === 'needs_you' ? 'needs_you' : 'all'}
              onChange={(value) => props.catalog.setFilter(value)}
            />
          </View>

          <If when={props.catalog.errors().length}>
            <View
              style={{
                backgroundColor: C.surface,
                borderRadius: radius(8),
                padding: 8,
                gap: 4,
              }}
            >
              <Each
                of={props.catalog.errors()}
                key={({ root, reason }) => JSON.stringify([root.rootId, String(reason)])}
              >
                {(item) => (
                  <Text
                    style={{
                      fontSize: fontSizes.small,
                      lineHeight: 16,
                      color: C.warning,
                    }}
                  >
                    {item().root.name} ·{' '}
                    {renderText(errorText(item().reason, 'Could not open the conversation.'))}
                  </Text>
                )}
              </Each>
            </View>
          </If>

          <If when={props.catalog.merged().loading || props.catalog.merged().waitingFor !== null}>
            <Text
              style={{
                fontSize: fontSizes.small,
                lineHeight: 16,
                color: C.muted,
                paddingHorizontal: 8,
                paddingVertical: 4,
              }}
            >
              {tr('Loading…')}
            </Text>
          </If>

          <If
            when={props.catalog.filter() === 'all'}
            else={
              <View style={{ gap: 2 }}>
                <Each of={props.catalog.merged().rows} key={(item) => sessionKey(item.ref)}>
                  {(item) => sessionRow(item, false)}
                </Each>
              </View>
            }
          >
            <Each of={props.catalog.groups()} key={(group) => group.key}>
              {(group) => {
                const open = () => !collapsed().has(group().key);
                const connectedCheckouts = () =>
                  group().checkouts.filter((item) =>
                    props
                      .roots()
                      .some(
                        (root) =>
                          root.rootId === item.rootId &&
                          root.connected &&
                          root.endpoints.includes('agent'),
                      ),
                  );
                const defaultCheckout = () => {
                  const list = connectedCheckouts();
                  return (
                    list.find((item) => item.rootId === props.target()?.rootId) ?? list[0] ?? null
                  );
                };
                return (
                  <View style={{ gap: 2, marginTop: 8 }}>
                    <View
                      style={{
                        height: 32,
                        flexDirection: 'row',
                        alignItems: 'center',
                      }}
                    >
                      <Button
                        accessibilityLabel={tr(open() ? 'Collapse {name}' : 'Expand {name}', {
                          name: group().name,
                        })}
                        onPress={() => toggleGroup(group().key)}
                        style={{
                          flex: 1,
                          minWidth: 0,
                          height: 32,
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 8,
                          paddingHorizontal: 8,
                          borderRadius: radius(8),
                        }}
                        hoverStyle={{ backgroundColor: stateLayer('quiet') }}
                        activeStyle={{ backgroundColor: stateLayer('press') }}
                        focusStyle={quietFocusStyle()}
                      >
                        <Icon
                          name={open() ? 'folderOpen' : 'folder'}
                          size={16}
                          color={C.secondary}
                        />
                        <Text
                          style={[
                            {
                              fontSize: fontSizes.body,
                              lineHeight: 20,
                              fontWeight: fontWeights.medium,
                              color: C.text,
                              flex: 1,
                              minWidth: 0,
                            },
                            { numberOfLines: 1 },
                          ]}
                        >
                          {/^[\/]|^[A-Za-z]:[\/]/.test(group().name)
                            ? shortPath(group().name)
                            : group().name}
                        </Text>
                        <Icon name={open() ? 'up' : 'down'} size={14} color={C.muted} />
                      </Button>
                      <If when={Boolean(defaultCheckout())}>
                        <Button
                          accessibilityLabel={tr('New conversation in {name}', {
                            name: group().name,
                          })}
                          tooltip={textTooltip(() =>
                            tr('New conversation in {name}', {
                              name: group().name,
                            }),
                          )}
                          disabled={props.creating()}
                          onPress={() => {
                            const target = defaultCheckout();
                            if (!target) return;
                            props.choose(target.rootId, target);
                            props.newConversation();
                          }}
                          style={{
                            width: 32,
                            height: 32,
                            alignItems: 'center',
                            justifyContent: 'center',
                            borderRadius: radius(8),
                          }}
                          focusStyle={controlFocusStyle()}
                          disabledStyle={controlDisabledStyle}
                        >
                          <Icon name="squarePen" color={C.muted} />
                        </Button>
                      </If>
                    </View>
                    <If when={open()}>
                      <If when={connectedCheckouts().length > 1}>
                        <Each
                          of={connectedCheckouts()}
                          key={({ rootId, path }) => checkoutKey(rootId, path)}
                        >
                          {(checkout) => {
                            const isSelectedCheckout = () =>
                              props.checkout()?.rootId === checkout().rootId &&
                              props.checkout()?.path === checkout().path;
                            return (
                              <Button
                                accessibilityLabel={tr('Use {path} on {computer}', {
                                  path: checkout().path,
                                  computer: machine(checkout().rootId),
                                })}
                                selected={isSelectedCheckout()}
                                onPress={() => props.choose(checkout().rootId, checkout())}
                                style={{
                                  minHeight: 28,
                                  paddingLeft: 28,
                                  paddingRight: 8,
                                  paddingVertical: 4,
                                  borderRadius: radius(8),
                                  flexDirection: 'row',
                                  alignItems: 'center',
                                  justifyContent: 'flex-start',
                                  gap: 6,
                                  backgroundColor: 'transparent',
                                  ...(isSelectedCheckout() ? selectedRowStyle() : {}),
                                }}
                                hoverStyle={{
                                  backgroundColor: stateLayer(
                                    isSelectedCheckout() ? 'selected' : 'quiet',
                                  ),
                                }}
                                activeStyle={{ backgroundColor: stateLayer('press') }}
                                focusStyle={quietFocusStyle()}
                              >
                                <Text
                                  style={[
                                    {
                                      fontSize: fontSizes.small,
                                      lineHeight: 16,
                                      fontWeight: isSelectedCheckout()
                                        ? fontWeights.medium
                                        : fontWeights.regular,
                                      color: isSelectedCheckout() ? C.text : C.secondary,
                                      flexShrink: 0,
                                    },
                                    { numberOfLines: 1 },
                                  ]}
                                >
                                  {machine(checkout().rootId)}
                                </Text>
                                <Text
                                  style={{
                                    fontSize: fontSizes.small,
                                    lineHeight: 16,
                                    color: C.muted,
                                    flexShrink: 0,
                                  }}
                                >
                                  ·
                                </Text>
                                <Text
                                  style={[
                                    {
                                      fontSize: fontSizes.small,
                                      lineHeight: 16,
                                      color: C.muted,
                                      flex: 1,
                                      minWidth: 0,
                                    },
                                    { numberOfLines: 1 },
                                  ]}
                                >
                                  {checkout().path}
                                </Text>
                                <If when={isSelectedCheckout()}>
                                  <Icon name="check" size={16} color={C.accentText} />
                                </If>
                              </Button>
                            );
                          }}
                        </Each>
                      </If>
                      <Each of={group().sessions} key={(item) => sessionKey(item.ref)}>
                        {(item) => sessionRow(item, true)}
                      </Each>
                    </If>
                  </View>
                );
              }}
            </Each>
          </If>
        </View>
      </Scroll>

      <View
        style={{
          ...(platform.idiom === 'terminal'
            ? { borderTopWidth: lineWidth(), borderTopColor: C.lineSoft }
            : {}),
          paddingTop: 8,
          marginTop: 4,
          gap: 2,
        }}
      >
        <SidebarNavRow icon="globe" label={tr('Maka Server')} onPress={props.configureServer} />
      </View>

      <Each of={actions() ? [actions()!] : []} key={(target) => target}>
        {(item) => {
          const target = item();
          return (
            <HostProvider value={target.host}>
              <SessionActions
                session={target.session}
                action={target.action}
                current={() => alive && actions() === target}
                close={() => {
                  invalidateActionIntent();
                  if (actions() === target) actions.set(null);
                }}
                notice={(msg) =>
                  toast.show({
                    id: 'workbench.root-session-action-error',
                    tone: 'danger',
                    message: renderText(msg),
                  })
                }
                change={(action) => runSessionAction(target, action)}
                openSession={(sessionId) => {
                  props.open({
                    rootId: target.ref.rootId,
                    sessionId,
                    kind: target.ref.kind,
                  });
                }}
              />
            </HostProvider>
          );
        }}
      </Each>
    </View>
  );
}

export function RootEmptyState(props: {
  root?: RootInfo;
  checkout?: ProjectCheckout | null;
  creating: boolean;
  retryCreation: boolean;
  newConversation(): void;
  openRooms?(root: RootInfo): void;
}) {
  const canCreate = () =>
    !props.creating && Boolean(props.root?.connected && props.root.endpoints.includes('agent'));
  return (
    <View
      style={{
        flex: 1,
        minHeight: 0,
        alignItems: 'center',
        justifyContent: 'center',
        padding: 24,
        gap: 16,
      }}
    >
      <HeroMark size={compact() ? 36 : 56} />
      <View style={{ alignItems: 'center', gap: 4, maxWidth: 400 }}>
        <Text style={{ ...titleTextStyle, color: C.text, textAlign: 'center' }}>
          {props.root?.name ?? tr('Computers')}
        </Text>
        <If when={props.checkout}>
          <Text
            style={[
              {
                fontSize: fontSizes.small,
                lineHeight: 16,
                color: C.muted,
                textAlign: 'center',
              },
              { numberOfLines: 1 },
            ]}
          >
            {props.checkout!.path}
          </Text>
        </If>
      </View>
      <View
        style={{
          flexDirection: 'row',
          flexWrap: 'wrap',
          justifyContent: 'center',
          gap: 8,
        }}
      >
        <InteractionAction
          label={props.retryCreation ? tr('Retry') : tr('New conversation')}
          primary
          disabled={!canCreate()}
          onPress={props.newConversation}
        />
        <If
          when={
            props.root?.kind === 'remote' &&
            props.root.connected &&
            props.root.endpoints.includes('agent') &&
            props.openRooms
          }
        >
          <InteractionAction label={tr('Rooms')} onPress={() => props.openRooms?.(props.root!)} />
        </If>
      </View>
    </View>
  );
}

export function ConnectComputer(props: {
  initial: { rootId?: string; name?: string };
  connect(input: ConnectRoot): Promise<void>;
  close(): void;
}) {
  const id = signal(props.initial.rootId ?? '');
  const address = signal('');
  const bearer = signal('');
  const name = signal(props.initial.name ?? '');
  const busy = signal(false);
  const failure = signal('');
  const ready = () => id().trim() && address().trim() && bearer().trim();

  const fieldStyle = () => ({
    height: 32,
    paddingHorizontal: 12,
    borderRadius: inputBorderRadius(),
    backgroundColor: C.background,
    borderWidth: lineWidth(),
    borderColor: C.line,
    color: C.text,
    placeholderColor: C.muted,
    ...inputTextStyle,
  });

  const labelStyle = () => ({
    fontSize: fontSizes.small,
    lineHeight: 16,
    fontWeight: fontWeights.medium,
    color: C.secondary,
  });

  const connect = async () => {
    if (!ready() || busy()) return;
    busy.set(true);
    failure.set('');
    try {
      await props.connect({
        rootId: id().trim(),
        endpoint: address().trim(),
        bearer: bearer().trim(),
        name: name().trim() || undefined,
      });
      bearer.set('');
      props.close();
    } catch (reason) {
      failure.set(renderText(errorText(reason, 'Could not connect to the computer.')));
    } finally {
      busy.set(false);
    }
  };
  return (
    <ModalDialog
      size="form"
      onCancel={() => {
        if (!busy()) props.close();
      }}
    >
      <DialogHeader title={tr('Connect computer')} />
      <View style={{ gap: 12 }}>
        <View style={{ gap: 4 }}>
          <Text style={labelStyle()}>{tr('Computer name')}</Text>
          <Input
            accessibilityLabel={tr('Computer name')}
            value={name()}
            onChange={({ value }) => name.set(value)}
            style={fieldStyle()}
            focusStyle={{ borderColor: C.accent }}
          />
        </View>
        <View style={{ gap: 4 }}>
          <Text style={labelStyle()}>{tr('Root ID')}</Text>
          <Input
            accessibilityLabel={tr('Root ID')}
            value={id()}
            onChange={({ value }) => id.set(value)}
            style={fieldStyle()}
            focusStyle={{ borderColor: C.accent }}
          />
        </View>
        <View style={{ gap: 4 }}>
          <Text style={labelStyle()}>{tr('WebSocket endpoint')}</Text>
          <Input
            accessibilityLabel={tr('WebSocket endpoint')}
            placeholder="wss://…"
            autoCapitalize="none"
            value={address()}
            onChange={({ value }) => address.set(value)}
            style={fieldStyle()}
            focusStyle={{ borderColor: C.accent }}
          />
        </View>
        <View style={{ gap: 4 }}>
          <Text style={labelStyle()}>{tr('Access token')}</Text>
          <Input
            accessibilityLabel={tr('Access token')}
            masked
            autoComplete="off"
            value={bearer()}
            onChange={({ value }) => bearer.set(value)}
            onSubmit={() => void connect()}
            style={fieldStyle()}
            focusStyle={{ borderColor: C.accent }}
          />
        </View>
      </View>
      <If when={failure()}>
        <Text
          role="alert"
          style={{
            fontSize: fontSizes.secondary,
            lineHeight: 20,
            color: C.danger,
          }}
        >
          {failure()}
        </Text>
      </If>
      <DialogFooter>
        <InteractionAction label={tr('Cancel')} disabled={busy()} onPress={props.close} />
        <InteractionAction
          label={busy() ? tr('Connecting…') : tr('Connect computer')}
          primary
          disabled={!ready() || busy()}
          onPress={() => void connect()}
        />
      </DialogFooter>
    </ModalDialog>
  );
}
