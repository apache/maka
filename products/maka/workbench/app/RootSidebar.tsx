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

import { Scroll, Text, View, platform, reduceMotion, signal, type JSX } from 'nsh';
import { Button, Input, Tab, Tabs } from 'nsh/base';
import { hasTopChromeBar, ownTitleBar } from './chrome';
import { Icon } from './Icon';
import { InteractionAction } from './InteractionComposer';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { HeroMark } from './QuickBar';
import { tr } from './locale';
import type { RootCatalog } from './rootCatalog';
import type { ConnectRoot } from './rootClient';
import {
  sessionKey,
  checkoutKey,
  checkoutPath,
  type ProjectCheckout,
  type RootInfo,
  type ScopedCatalogRow,
  type ScopedSessionRef,
} from './scopedRoots';
import { errorText, renderText } from './text';
import {
  C,
  compact,
  controlDisabledStyle,
  fontSizes,
  fontWeights,
  IconButton,
  ink,
  inputBorderRadius,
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
        color={props.selected ? C.text : terminal ? C.secondary : C.muted}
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
        minHeight: 24,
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
                minHeight: 20,
                paddingHorizontal: 8,
                paddingVertical: 2,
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
  local(): void;
  toggle(): void;
  dialog?: boolean;
  pin?: () => void;
  suppressHover(): void;
}) {
  const machine = (rootId: string) =>
    props.roots().find((root) => root.rootId === rootId)?.name ?? rootId;

  const canCreate = () =>
    !props.creating() &&
    Boolean(props.target()?.connected && props.target()?.endpoints.includes('agent'));

  const sessionRow = (item: () => ScopedCatalogRow, inGroup: boolean): JSX.Element => {
    const isSelected = () =>
      sessionKey(item().ref) === (props.selected() && sessionKey(props.selected()!));
    const waiting = () => item().session.activity === 'waiting';
    const meta = () => {
      const host = machine(item().ref.rootId);
      if (inGroup) return host;
      const path = shortPath(checkoutPath(item().session));
      return path ? `${host} · ${path}` : host;
    };
    return (
      <Button
        selected={isSelected()}
        accessibilityLabel={tr('{title} on {computer}', {
          title: item().session.title || tr('Untitled conversation'),
          computer: machine(item().ref.rootId),
        })}
        onPress={() => props.open(item().ref)}
        style={{
          minHeight: 32,
          paddingLeft: inGroup ? 32 : 8,
          paddingRight: 8,
          paddingVertical: 4,
          borderRadius: radius(8),
          alignItems: 'stretch',
          justifyContent: 'center',
          gap: 2,
          backgroundColor: 'transparent',
          ...(isSelected() ? selectedRowStyle() : {}),
        }}
        hoverStyle={{ backgroundColor: stateLayer(isSelected() ? 'selected' : 'quiet') }}
        activeStyle={{ backgroundColor: stateLayer('press') }}
        focusStyle={quietFocusStyle()}
      >
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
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
          <If when={waiting()}>
            <View
              style={{
                width: 6,
                height: 6,
                borderRadius: 3,
                flexShrink: 0,
                backgroundColor: C.accent,
              }}
            />
          </If>
        </View>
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
      </Button>
    );
  };

  return (
    <View
      style={{
        flex: 1,
        minHeight: 0,
        paddingHorizontal: 8,
        paddingTop: hasTopChromeBar() && !props.dialog ? 4 : 0,
        paddingBottom: 8,
      }}
    >
      <If when={ownTitleBar && !hasTopChromeBar() && !props.dialog}>
        <SidebarTitleRow
          toggle={props.toggle}
          pin={props.pin}
          suppressHover={props.suppressHover}
        />
      </If>

      <View style={{ gap: 2 }}>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
          <View style={{ flex: 1, minWidth: 0 }}>
            <SidebarNavRow icon="back" label={tr('This computer')} onPress={props.local} />
          </View>
          <If when={platform.idiom === 'terminal' && !props.dialog}>
            <IconButton
              compact
              icon="sidebarCollapse"
              label={tr('Hide sidebar')}
              onPress={props.toggle}
            />
          </If>
        </View>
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

      <Scroll style={{ flex: 1, minHeight: 0, marginTop: 8 }}>
        <View style={{ gap: 4, paddingBottom: 8 }}>
          <View style={{ minHeight: 28, justifyContent: 'center', paddingHorizontal: 8 }}>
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
                  root().kind === 'remote' &&
                  root().connected &&
                  root().endpoints.includes('agent');
                const roomsVisible = () =>
                  platform.idiom === 'terminal' || hovered() || focusedWithin();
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
                        <If when={!root().connected && !connecting()}>
                          <View
                            style={{
                              width: 6,
                              height: 6,
                              borderRadius: 3,
                              backgroundColor: root().mirrored ? C.warning : C.muted,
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
                  <Text style={{ fontSize: fontSizes.small, lineHeight: 16, color: C.warning }}>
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
              {(group) => (
                <View style={{ gap: 2, marginTop: 8 }}>
                  <View
                    style={{
                      height: 32,
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 8,
                      paddingHorizontal: 8,
                    }}
                  >
                    <Icon name="folderOpen" size={16} color={C.muted} />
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
                      {group().name}
                    </Text>
                  </View>
                  <Each
                    of={group().checkouts.filter((item) =>
                      props.roots().some((root) => root.rootId === item.rootId && root.connected),
                    )}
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
                            paddingLeft: 32,
                            paddingRight: 8,
                            paddingVertical: 4,
                            borderRadius: radius(8),
                            flexDirection: 'row',
                            alignItems: 'center',
                            justifyContent: 'flex-start',
                            gap: 4,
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
                            · {checkout().path}
                          </Text>
                          <If when={isSelectedCheckout()}>
                            <Icon name="check" size={16} color={C.accentText} />
                          </If>
                        </Button>
                      );
                    }}
                  </Each>
                  <Each of={group().sessions} key={(item) => sessionKey(item.ref)}>
                    {(item) => sessionRow(item, true)}
                  </Each>
                </View>
              )}
            </Each>
          </If>

          <If when={props.catalog.merged().hasMore && props.catalog.merged().waitingFor === null}>
            <Button
              accessibilityLabel={tr('Load more')}
              onPress={props.catalog.more}
              style={{
                height: 32,
                paddingHorizontal: 8,
                borderRadius: radius(8),
                alignItems: 'flex-start',
                justifyContent: 'center',
              }}
              hoverStyle={{ backgroundColor: stateLayer('quiet') }}
              activeStyle={{ backgroundColor: stateLayer('press') }}
              focusStyle={quietFocusStyle()}
            >
              <Text
                style={{
                  fontSize: fontSizes.secondary,
                  lineHeight: 20,
                  color: C.secondary,
                }}
              >
                {tr('Load more')}
              </Text>
            </Button>
          </If>
        </View>
      </Scroll>

      <View
        style={{
          borderTopWidth: lineWidth(),
          borderTopColor: C.lineSoft,
          paddingTop: 8,
          marginTop: 4,
          gap: 2,
        }}
      >
        <SidebarNavRow icon="globe" label={tr('Maka Server')} onPress={props.configureServer} />
      </View>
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
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', justifyContent: 'center', gap: 8 }}>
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
          style={{ fontSize: fontSizes.secondary, lineHeight: 20, color: C.danger }}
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
