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

import { Text, View, platform, signal } from 'nsh';
import { Popover } from 'nsh/base';
import { wslStateCaption } from './ComputerModals';
import { Icon } from './Icon';
import { tr } from './locale';
import type { RootCatalog } from './rootCatalog';
import type {
  ProjectCheckout,
  RootInfo,
  ScopedSessionRef,
  WslEnvironmentInfo,
} from './scopedRoots';
import {
  Button,
  C,
  IconButton,
  controlDisabledStyle,
  floatingStyle,
  fontSizes,
  fontWeights,
  isTouchIdiom,
  lineWidth,
  menuDetailTextStyle,
  quietFocusStyle,
  radius,
  sectionHeaderTextStyle,
  selectedRowStyle,
  stateLayer,
  textTooltip,
} from './ui';

export type WorkspaceBrowserFleet = {
  localRootId: string | null;
  activeRootId(): string | null;
  roots(): readonly RootInfo[];
  wslEnvs(): readonly WslEnvironmentInfo[];
  selectedRef(): ScopedSessionRef | null;
  catalog: RootCatalog;
  computerFilter(): string | null;
  setComputerFilter(rootId: string | null): void;
  openSession(ref: ScopedSessionRef): void;
  newConversationOn(rootId: string, checkout?: ProjectCheckout): void;
  newConversationMulti(): void;
  activateWsl(distro: string): void;
  connectComputer?(): void;
  openRemoteSettings(): void;
  openRoomsOn?(root: RootInfo): void;
  openOfflineMirror(root: RootInfo): void;
  searchAcrossComputers?(): void;
  onRemoteSessionRemoved?(ref: ScopedSessionRef): void;
};

type ComputerRow =
  | { kind: 'root'; key: string; root: RootInfo }
  | { kind: 'wsl-standby'; key: string; env: WslEnvironmentInfo };

export function ComputerFilterPopover(props: { fleet: WorkspaceBrowserFleet }) {
  const open = signal(false);

  const items = (): ComputerRow[] => {
    const roots = props.fleet
      .roots()
      .filter(
        (root) =>
          root.kind === 'local' ||
          !root.connected ||
          root.endpoints.includes('agent') ||
          root.mirrored,
      );
    const connectedWslDistros = new Set(
      roots.filter((r) => r.kind === 'wsl' && r.wslDistro).map((r) => r.wslDistro!),
    );
    const rows: ComputerRow[] = roots.map((root) => ({
      kind: 'root',
      key: `root:${root.rootId}`,
      root,
    }));
    for (const env of props.fleet.wslEnvs()) {
      if (!connectedWslDistros.has(env.distro)) {
        rows.push({ kind: 'wsl-standby', key: `wsl:${env.distro}`, env });
      }
    }
    return rows;
  };

  const activeFilterRoot = () => {
    const filter = props.fleet.computerFilter();
    if (!filter) return null;
    return props.fleet.roots().find((r) => r.rootId === filter) ?? null;
  };

  const attentionTone = (): 'warning' | 'accent' | null => {
    const hasOfflineOrError =
      props.fleet.roots().some((r) => r.kind !== 'local' && !r.connected) ||
      props.fleet.wslEnvs().some((e) => e.state === 'error' || e.state === 'reconnecting');
    if (hasOfflineOrError) return 'warning';
    const hasConnecting = props.fleet.wslEnvs().some((e) => e.state === 'connecting');
    if (hasConnecting) return 'accent';
    return null;
  };

  const hasMirrored = () => props.fleet.roots().some((r) => r.mirrored);

  return (
    <Popover
      open={open()}
      onOpenChange={({ open: next }) => open.set(next)}
      align="end"
      offset={4}
      margin={8}
      popupStyle={{
        ...floatingStyle(),
        width: 260,
        padding: 4,
        gap: 2,
      }}
      trigger={
        <Button
          testID="computer-filter-trigger"
          accessibilityLabel={
            activeFilterRoot()
              ? activeFilterRoot()!.kind === 'local'
                ? tr('This computer')
                : activeFilterRoot()!.name
              : tr('Computers')
          }
          tooltip={textTooltip(() =>
            activeFilterRoot()
              ? activeFilterRoot()!.kind === 'local'
                ? tr('This computer')
                : activeFilterRoot()!.name
              : tr('Computers'),
          )}
          selected={open() || activeFilterRoot() !== null}
          style={{
            height: 28,
            minWidth: 28,
            paddingHorizontal: activeFilterRoot() ? 7 : 0,
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'center',
            gap: 5,
            borderRadius: radius(8),
            backgroundColor: activeFilterRoot() ? stateLayer('selected') : 'transparent',
            maxWidth: 120,
          }}
          selectedStyle={{ backgroundColor: stateLayer('selected') }}
          surface="subtle"
          focusStyle={quietFocusStyle()}
          disabledStyle={controlDisabledStyle}
        >
          <View style={{ position: 'relative', alignItems: 'center', justifyContent: 'center' }}>
            <Icon
              name={
                activeFilterRoot()?.kind === 'wsl'
                  ? 'terminal'
                  : activeFilterRoot()?.kind === 'local'
                    ? 'app'
                    : 'globe'
              }
              size={14}
              color={activeFilterRoot() ? C.text : C.muted}
            />
            <If when={!activeFilterRoot() && attentionTone() !== null}>
              <View
                style={{
                  position: 'absolute',
                  top: -2,
                  right: -2,
                  width: 5,
                  height: 5,
                  borderRadius: 2.5,
                  backgroundColor: attentionTone() === 'warning' ? C.warning : C.accent,
                }}
              />
            </If>
          </View>
          <If when={activeFilterRoot() !== null}>
            <Text
              style={[
                {
                  ...menuDetailTextStyle,
                  fontWeight: fontWeights.medium,
                  color: C.text,
                  flexShrink: 1,
                },
                { numberOfLines: 1 },
              ]}
            >
              {activeFilterRoot()!.kind === 'local'
                ? tr('This computer')
                : activeFilterRoot()!.name}
            </Text>
          </If>
        </Button>
      }
    >
      <Text
        style={{
          ...sectionHeaderTextStyle(),
          paddingHorizontal: 8,
          paddingVertical: 6,
        }}
      >
        {tr('Computers')}
      </Text>
      <Button
        accessibilityLabel={tr('All')}
        selected={props.fleet.computerFilter() === null}
        onPress={() => {
          props.fleet.setComputerFilter(null);
          open.set(false);
        }}
        style={{
          height: 30,
          paddingHorizontal: 8,
          borderRadius: radius(8),
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          ...(props.fleet.computerFilter() === null ? selectedRowStyle() : {}),
        }}
        surface="subtle"
        focusStyle={quietFocusStyle()}
      >
        <Icon
          name="globe"
          size={14}
          color={props.fleet.computerFilter() === null ? C.text : C.secondary}
        />
        <Text
          style={{
            flex: 1,
            fontSize: fontSizes.body,
            fontWeight:
              props.fleet.computerFilter() === null ? fontWeights.medium : fontWeights.regular,
            color: C.text,
          }}
        >
          {tr('All')}
        </Text>
        <If when={props.fleet.computerFilter() === null}>
          <Icon name="check" size={14} color={C.accentText} />
        </If>
      </Button>

      <View
        style={{
          height: lineWidth(),
          backgroundColor: C.lineSoft,
          marginVertical: 4,
          marginHorizontal: 4,
        }}
      />

      <Each of={items()} key={(item) => item.key}>
        {(item) => {
          const hovered = signal(false);
          if (item().kind === 'wsl-standby') {
            const env = () => (item() as Extract<ComputerRow, { kind: 'wsl-standby' }>).env;
            const caption = () => wslStateCaption(env());
            const dotColor = () =>
              env().state === 'error'
                ? C.danger
                : env().state === 'connecting' || env().state === 'reconnecting'
                  ? C.warning
                  : C.muted;
            return (
              <Button
                accessibilityLabel={caption() ? `${env().distro} · ${caption()}` : env().distro}
                onPress={() => {
                  open.set(false);
                  props.fleet.activateWsl(env().distro);
                }}
                style={{
                  height: 32,
                  paddingHorizontal: 8,
                  borderRadius: radius(8),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 8,
                }}
                surface="subtle"
                focusStyle={quietFocusStyle()}
              >
                <View
                  style={{ width: 6, height: 6, borderRadius: 3, backgroundColor: dotColor() }}
                />
                <Icon name="terminal" size={13} color={C.secondary} />
                <Text
                  style={[
                    { flex: 1, minWidth: 0, fontSize: fontSizes.body, color: C.text },
                    { numberOfLines: 1 },
                  ]}
                >
                  {env().distro}
                </Text>
                <If when={caption().length > 0}>
                  <Text
                    style={[
                      {
                        ...menuDetailTextStyle,
                        color: env().state === 'error' ? C.danger : C.muted,
                        flexShrink: 0,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {caption()}
                  </Text>
                </If>
              </Button>
            );
          }

          const root = () => (item() as Extract<ComputerRow, { kind: 'root' }>).root;
          const isSelected = () => props.fleet.computerFilter() === root().rootId;
          const reconnecting = () => !root().connected && root().state === 'reconnecting';
          const connecting = () => !root().connected && root().connecting;
          const canRooms = () =>
            (root().kind === 'remote' || root().kind === 'wsl') &&
            root().connected &&
            root().endpoints.includes('agent') &&
            Boolean(props.fleet.openRoomsOn);
          const statusLabel = () => {
            const r = root();
            if (r.connected) {
              if (r.kind === 'remote' && r.rttMs != null) {
                const mode = r.state === 'relay' ? tr('Relay') : tr('Direct');
                return `${mode} · ${r.rttMs} ms`;
              }
              return null;
            }
            if (reconnecting()) return tr('Reconnecting…');
            if (connecting()) return tr('Connecting…');
            return tr('Offline');
          };
          const displayName = () => (root().kind === 'local' ? tr('This computer') : root().name);

          return (
            <View
              onMouseEnter={() => hovered.set(true)}
              onMouseLeave={() => hovered.set(false)}
              style={{
                height: 32,
                flexDirection: 'row',
                alignItems: 'center',
                borderRadius: radius(8),
                ...(isSelected()
                  ? selectedRowStyle()
                  : hovered()
                    ? { backgroundColor: stateLayer('hover') }
                    : {}),
              }}
            >
              <Button
                accessibilityLabel={displayName()}
                selected={isSelected()}
                onPress={() => {
                  const r = root();
                  open.set(false);
                  if (!r.connected && r.mirrored && !connecting()) {
                    props.fleet.setComputerFilter(r.rootId);
                    props.fleet.openOfflineMirror(r);
                  } else {
                    props.fleet.setComputerFilter(isSelected() ? null : r.rootId);
                  }
                }}
                style={{
                  flex: 1,
                  minWidth: 0,
                  height: 32,
                  paddingHorizontal: 8,
                  borderRadius: radius(8),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 8,
                }}
                focusStyle={quietFocusStyle()}
              >
                <View
                  style={{
                    width: 6,
                    height: 6,
                    borderRadius: 3,
                    flexShrink: 0,
                    backgroundColor: root().connected
                      ? C.success
                      : root().mirrored || reconnecting() || connecting()
                        ? C.warning
                        : C.muted,
                  }}
                />
                <Text
                  style={[
                    {
                      flex: 1,
                      minWidth: 0,
                      fontSize: fontSizes.body,
                      fontWeight: isSelected() ? fontWeights.medium : fontWeights.regular,
                      color: root().connected || root().mirrored ? C.text : C.muted,
                    },
                    { numberOfLines: 1 },
                  ]}
                >
                  {displayName()}
                </Text>
                <If when={statusLabel() !== null}>
                  <Text
                    style={[
                      {
                        ...menuDetailTextStyle,
                        color: !root().connected && root().mirrored ? C.warning : C.muted,
                        flexShrink: 0,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {statusLabel()}
                  </Text>
                </If>
                <If when={isSelected()}>
                  <Icon name="check" size={14} color={C.accentText} />
                </If>
              </Button>
              <If
                when={canRooms() && (hovered() || isTouchIdiom() || platform.idiom === 'terminal')}
              >
                <View style={{ marginRight: 4, flexShrink: 0 }}>
                  <IconButton
                    compact
                    icon="rooms"
                    label={tr('{title} on {computer}', {
                      title: tr('Rooms'),
                      computer: root().name,
                    })}
                    onPress={() => {
                      open.set(false);
                      props.fleet.openRoomsOn?.(root());
                    }}
                  />
                </View>
              </If>
            </View>
          );
        }}
      </Each>

      <View
        style={{
          height: lineWidth(),
          backgroundColor: C.lineSoft,
          marginVertical: 4,
          marginHorizontal: 4,
        }}
      />

      <If when={hasMirrored() && Boolean(props.fleet.searchAcrossComputers)}>
        <Button
          accessibilityLabel={tr('Search across computers')}
          onPress={() => {
            open.set(false);
            props.fleet.searchAcrossComputers?.();
          }}
          style={{
            height: 30,
            paddingHorizontal: 8,
            borderRadius: radius(8),
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
          }}
          surface="subtle"
          focusStyle={quietFocusStyle()}
        >
          <Icon name="search" size={14} color={C.secondary} />
          <Text style={{ fontSize: fontSizes.body, color: C.secondary, flex: 1 }}>
            {tr('Search across computers')}
          </Text>
        </Button>
      </If>
      <If when={Boolean(props.fleet.connectComputer)}>
        <Button
          accessibilityLabel={tr('Connect computer')}
          onPress={() => {
            open.set(false);
            props.fleet.connectComputer?.();
          }}
          style={{
            height: 30,
            paddingHorizontal: 8,
            borderRadius: radius(8),
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
          }}
          surface="subtle"
          focusStyle={quietFocusStyle()}
        >
          <Icon name="plus" size={14} color={C.secondary} />
          <Text style={{ fontSize: fontSizes.body, color: C.secondary, flex: 1 }}>
            {tr('Connect computer')}
          </Text>
        </Button>
      </If>
      <Button
        accessibilityLabel={tr('Maka Server')}
        onPress={() => {
          open.set(false);
          props.fleet.openRemoteSettings();
        }}
        style={{
          height: 30,
          paddingHorizontal: 8,
          borderRadius: radius(8),
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
        }}
        surface="subtle"
        focusStyle={quietFocusStyle()}
      >
        <Icon name="settings" size={14} color={C.secondary} />
        <Text style={{ fontSize: fontSizes.body, color: C.secondary, flex: 1 }}>
          {tr('Maka Server')}
        </Text>
      </Button>
    </Popover>
  );
}
