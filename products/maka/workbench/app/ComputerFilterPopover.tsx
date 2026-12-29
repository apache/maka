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

import { host } from 'maka/host';
import { HostUpdates, type HostUpdateStatus } from './HostUpdates';
import { type JSX, Text, View, platform, signal } from 'nsh';
import { wslStateCaption } from './ComputerModals';
import { Popover, sidebarTitleButtonStyle } from './Workbench';
import { Icon } from './Icon';
import { CONTROL_RADIUS } from './sideCardLayout';
import { tr } from './locale';
import type { Host } from './host';
import type { BakaWorkbench } from './bakaWorkbench';
import type { RecallAnchor } from './RecallSearch';
import type { RootCatalog } from './rootCatalog';
import type { FleetMarkReadTarget } from './sidebarMultiComputer';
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
  menuLabelStyle,
  menuSeparatorStyle,
  captionTextStyle,
  quietFocusStyle,
  radius,
  selectedRowStyle,
  stateLayer,
  textTooltip,
} from './ui';

export type WorkspaceBrowserFleet = {
  roomWorkspace?():
    | import('../../../../packages/plugin-sdk/src/workbench-views.js').RoomWorkspaceHandle<JSX.Element>
    | null;
  roomActive?(): boolean;
  bakaWorkbench?: BakaWorkbench | undefined;
  localRootId: string | null;
  activeRootId(): string | null;
  roots(): readonly RootInfo[];
  wslEnvs(): readonly WslEnvironmentInfo[];
  selectedRef(): ScopedSessionRef | null;
  catalog: RootCatalog;
  computerFilter(): string | null;
  setComputerFilter(rootId: string | null): void;
  openSession(ref: ScopedSessionRef, homeRoomSessionId?: string | null): void;
  newConversationOn(rootId: string, checkout?: ProjectCheckout): void;
  newConversationMulti(): void;
  activateWsl(distro: string): void;
  connectComputer?(): void;
  openRemoteSettings(): void;
  openSettingsOn?(root: RootInfo, page?: string): void;
  openRoomsOn?(root: RootInfo): void;
  openBakaOn?(rootId?: string | null): void;
  activateWslForBaka?(distro: string): void;
  activatingBakaWsl?(): string | null;
  openAutomationsOn?(rootId?: string | null, sessionFilter?: string | null): void;
  activateWslForAutomations?(distro: string): void;
  activatingAutomationsWsl?(): string | null;
  automationsActive?(): boolean;
  openOfflineMirror(root: RootInfo): void;
  recall?: {
    search(): void;
    resolveHost(rootId: string): Promise<Host>;
    open(
      ref: ScopedSessionRef,
      anchor?: RecallAnchor,
      homeRoomSessionId?: string | null,
    ): Promise<boolean>;
    takeAnchor(rootId: string, sessionId: string): RecallAnchor | undefined;
  };
  searchAcrossComputers?(): void;
  confirmRemoteSessionRemoval?(ref: ScopedSessionRef, current: () => boolean): Promise<boolean>;
  onRemoteSessionRemoved?(ref: ScopedSessionRef): void;
  markReadTargets?(
    targets: readonly FleetMarkReadTarget[],
    options?: { readonly expandUnreadRoots?: readonly string[] },
  ): Promise<void>;
  markingRead?(): boolean;
};

type ComputerRow =
  | { kind: 'root'; key: string; root: RootInfo }
  | { kind: 'wsl-standby'; key: string; env: WslEnvironmentInfo };

export function standbyWsl(
  roots: readonly RootInfo[],
  environments: readonly WslEnvironmentInfo[],
) {
  const known = new Set(roots.filter((root) => root.kind === 'wsl').map((root) => root.wslDistro));
  return environments.filter((env) => !known.has(env.distro));
}

export function WslComputerRow(props: {
  env: WslEnvironmentInfo;
  activating?: boolean;
  disabled?: boolean;
  onPress(): void;
}) {
  const caption = () => (props.activating ? tr('Connecting…') : wslStateCaption(props.env));
  const isError = () => !props.activating && props.env.state === 'error';
  const dotColor = () =>
    isError()
      ? C.danger
      : props.activating || props.env.state === 'connecting' || props.env.state === 'reconnecting'
        ? C.warning
        : C.muted;
  return (
    <Button
      accessibilityLabel={caption() ? `${props.env.distro} · ${caption()}` : props.env.distro}
      disabled={props.disabled}
      onPress={props.onPress}
      style={{
        minHeight: 32,
        paddingHorizontal: 8,
        paddingVertical: 6,
        borderRadius: radius(8),
        flexDirection: 'row',
        alignItems: 'flex-start',
        gap: 8,
      }}
      surface="subtle"
      focusStyle={quietFocusStyle()}
      disabledStyle={controlDisabledStyle}
    >
      <View
        style={{ height: 20, flexDirection: 'row', alignItems: 'center', gap: 8, flexShrink: 0 }}
      >
        <View style={{ width: 6, height: 6, borderRadius: 3, backgroundColor: dotColor() }} />
        <Icon name="terminal" size={13} color={C.secondary} />
      </View>
      <View style={{ flex: 1, minWidth: 0 }}>
        <Text
          style={[
            { fontSize: fontSizes.body, lineHeight: 20, color: C.text },
            { numberOfLines: 1, textOverflow: 'ellipsis' },
          ]}
        >
          {props.env.distro}
        </Text>
        <If when={caption().length > 0}>
          <Text
            style={[
              { ...menuDetailTextStyle, color: isError() ? C.danger : C.muted },
              { numberOfLines: 2, textOverflow: 'ellipsis' },
            ]}
          >
            {caption()}
          </Text>
        </If>
      </View>
    </Button>
  );
}

export function ComputerFilterPopover(props: { fleet: WorkspaceBrowserFleet }) {
  const update = signal<RootInfo | null>(null);
  return (
    <>
      <ComputerMenu fleet={props.fleet} onUpdate={(root) => update.set(root)} />
      <If when={update()}>
        {(target) => {
          let admission = target().admission!;
          return (
            <HostUpdates
              name={target().name}
              rootId={target().rootId}
              send={async (request, deploymentId) => {
                const reply = (await host.peerHostUpdate(target().rootId, admission, {
                  request,
                  deploymentId,
                })) as { admission: string; status: HostUpdateStatus };
                admission = reply.admission;
                return reply.status;
              }}
              close={() => update.set(null)}
            />
          );
        }}
      </If>
    </>
  );
}

function ComputerMenu(props: { fleet: WorkspaceBrowserFleet; onUpdate(root: RootInfo): void }) {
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
          tooltip={textTooltip(
            () =>
              activeFilterRoot()
                ? activeFilterRoot()!.kind === 'local'
                  ? tr('This computer')
                  : activeFilterRoot()!.name
                : tr('Computers'),
            'bottom',
          )}
          selected={open() || activeFilterRoot() !== null}
          style={{
            ...sidebarTitleButtonStyle(),
            backgroundColor: activeFilterRoot() ? stateLayer('selected') : 'transparent',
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
              color={activeFilterRoot() ? C.accentText : C.muted}
            />
            <If when={activeFilterRoot() !== null || attentionTone() !== null}>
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
        </Button>
      }
    >
      <Text style={menuLabelStyle()}>{tr('Computers')}</Text>
      <Button
        accessibilityLabel={tr('All')}
        selected={props.fleet.computerFilter() === null}
        onPress={() => {
          props.fleet.setComputerFilter(null);
          open.set(false);
        }}
        style={{
          height: 32,
          paddingHorizontal: 8,
          borderRadius: radius(8),
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          ...(props.fleet.computerFilter() === null ? selectedRowStyle() : {}),
        }}
        surface="subtle"
      >
        <Icon
          name="globe"
          size={14}
          color={props.fleet.computerFilter() === null ? C.text : C.secondary}
        />
        <Text
          style={{
            flex: 1,
            ...captionTextStyle,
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

      <View style={menuSeparatorStyle()} />

      <Each of={items()} key={(item) => item.key}>
        {(item) => {
          const hovered = signal(false);
          if (item().kind === 'wsl-standby') {
            const env = () => (item() as Extract<ComputerRow, { kind: 'wsl-standby' }>).env;
            return (
              <WslComputerRow
                env={env()}
                onPress={() => {
                  open.set(false);
                  props.fleet.activateWsl(env().distro);
                }}
              />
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
          const canUpdate = () => root().updateSupported && Boolean(root().admission);
          const canSettings = () => root().connected && Boolean(props.fleet.openSettingsOn);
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
                  if (
                    !r.connected &&
                    r.kind === 'wsl' &&
                    r.wslDistro &&
                    !connecting() &&
                    !reconnecting()
                  ) {
                    props.fleet.activateWsl(r.wslDistro);
                  } else if (!r.connected && r.mirrored && !connecting()) {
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
                when={
                  (canRooms() || canSettings() || canUpdate()) &&
                  (hovered() || isTouchIdiom() || platform.idiom === 'terminal')
                }
              >
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 2,
                    marginRight: 4,
                    flexShrink: 0,
                  }}
                >
                  <If when={canRooms()}>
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
                  </If>
                  <If when={canUpdate()}>
                    <IconButton
                      compact
                      icon="download"
                      label={tr('Update {name}', { name: displayName() })}
                      onPress={() => {
                        open.set(false);
                        props.onUpdate(root());
                      }}
                    />
                  </If>
                  <If when={canSettings()}>
                    <IconButton
                      compact
                      icon="settings"
                      label={tr('{title} on {computer}', {
                        title: tr('Settings'),
                        computer: displayName(),
                      })}
                      onPress={() => {
                        open.set(false);
                        props.fleet.openSettingsOn?.(root());
                      }}
                    />
                  </If>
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

export function ComputerSwitcher(props: {
  title: string;
  sidebar?: boolean;
  testID?: string;
  roots: () => readonly RootInfo[];
  wslEnvs: () => readonly WslEnvironmentInfo[];
  activeRootId: () => string | null;
  activatingDistro: () => string | null;
  onSelectRoot: (rootId: string) => void;
  onActivateWsl: (distro: string) => void;
  badgeForRoot?: (rootId: string) => 'unread' | 'active' | null;
}) {
  const open = signal(false);

  const items = (): ComputerRow[] => {
    const roots = props.roots();
    const rows: ComputerRow[] = roots.map((root) => ({
      kind: 'root',
      key: `root:${root.rootId}`,
      root,
    }));
    for (const env of standbyWsl(roots, props.wslEnvs())) {
      rows.push({ kind: 'wsl-standby', key: `wsl:${env.distro}`, env });
    }
    return rows;
  };

  const activeRoot = () => {
    const id = props.activeRootId();
    return id ? (props.roots().find((r) => r.rootId === id) ?? null) : null;
  };

  const activeLabel = () => {
    const activating = props.activatingDistro();
    if (activating) return activating;
    const root = activeRoot();
    if (!root) return tr('Computers');
    return root.kind === 'local' ? tr('This computer') : root.name;
  };

  const activeDotColor = () => {
    if (props.activatingDistro()) return C.warning;
    const root = activeRoot();
    if (!root) return C.muted;
    if (root.connected) return C.success;
    return root.state === 'reconnecting' || root.connecting ? C.warning : C.muted;
  };

  const activeIcon = () => {
    if (props.activatingDistro()) return 'terminal' as const;
    const root = activeRoot();
    if (root?.kind === 'wsl') return 'terminal' as const;
    if (root?.kind === 'local') return 'app' as const;
    return 'globe' as const;
  };

  return (
    <Popover
      open={open()}
      onOpenChange={({ open: next }) => open.set(next)}
      style={
        props.sidebar
          ? { minWidth: 0, maxWidth: '100%', flexShrink: 1, alignSelf: 'stretch' }
          : undefined
      }
      align="start"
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
          testID={props.testID ?? 'computer-switcher'}
          accessibilityLabel={tr('{title} on {computer}', {
            title: props.title,
            computer: activeLabel(),
          })}
          tooltip={textTooltip(() =>
            tr('{title} on {computer}', {
              title: props.title,
              computer: activeLabel(),
            }),
          )}
          selected={open()}
          style={{
            height: props.sidebar ? 32 : 26,
            paddingHorizontal: 8,
            maxWidth: props.sidebar ? '100%' : 240,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
            borderRadius: radius(CONTROL_RADIUS),
            backgroundColor: props.sidebar ? C.sheet : stateLayer('hover'),
          }}
          selectedStyle={{ backgroundColor: stateLayer('selected') }}
          surface="subtle"
          focusStyle={quietFocusStyle()}
          disabledStyle={controlDisabledStyle}
        >
          <View
            style={{
              width: 6,
              height: 6,
              borderRadius: 3,
              flexShrink: 0,
              backgroundColor: activeDotColor(),
            }}
          />
          <Icon name={activeIcon()} size={props.sidebar ? 15 : 13} color={C.secondary} />
          <Text
            style={[
              {
                ...menuDetailTextStyle,
                ...(props.sidebar ? { flexGrow: 1, fontSize: fontSizes.secondary } : {}),
                fontWeight: fontWeights.medium,
                color: C.text,
                flexShrink: 1,
                minWidth: 0,
              },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {activeLabel()}
          </Text>
          <Icon name="down" size={13} color={C.muted} />
        </Button>
      }
    >
      <Text style={menuLabelStyle()}>{tr('Computers')}</Text>
      <Each of={items()} key={(item) => item.key}>
        {(item) => {
          if (item().kind === 'wsl-standby') {
            const env = () => (item() as Extract<ComputerRow, { kind: 'wsl-standby' }>).env;
            const activating = () => props.activatingDistro() === env().distro;
            return (
              <WslComputerRow
                env={env()}
                activating={activating()}
                disabled={env().wslVersion === 1 || activating()}
                onPress={() => {
                  open.set(false);
                  props.onActivateWsl(env().distro);
                }}
              />
            );
          }

          const root = () => (item() as Extract<ComputerRow, { kind: 'root' }>).root;
          const isSelected = () =>
            props.activatingDistro() === null && props.activeRootId() === root().rootId;
          const reconnecting = () => !root().connected && root().state === 'reconnecting';
          const connecting = () =>
            (!root().connected && root().connecting) ||
            (root().kind === 'wsl' &&
              root().wslDistro !== undefined &&
              props.activatingDistro() === root().wslDistro);
          const canActivateOfflineWsl = () =>
            !root().connected &&
            root().kind === 'wsl' &&
            Boolean(root().wslDistro) &&
            !reconnecting() &&
            !connecting();
          const statusLabel = () => {
            const r = root();
            if (r.connected) return null;
            if (reconnecting()) return tr('Reconnecting…');
            if (connecting()) return tr('Connecting…');
            return tr('Offline');
          };
          const displayName = () => (root().kind === 'local' ? tr('This computer') : root().name);

          return (
            <Button
              accessibilityLabel={displayName()}
              selected={isSelected()}
              disabled={!root().connected && !canActivateOfflineWsl()}
              onPress={() => {
                const r = root();
                open.set(false);
                if (!r.connected && r.kind === 'wsl' && r.wslDistro) {
                  props.onActivateWsl(r.wslDistro);
                  return;
                }
                if (!isSelected()) props.onSelectRoot(r.rootId);
              }}
              style={{
                height: 32,
                paddingHorizontal: 8,
                borderRadius: radius(8),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
                ...(isSelected() ? selectedRowStyle() : {}),
              }}
              surface="subtle"
              focusStyle={quietFocusStyle()}
              disabledStyle={controlDisabledStyle}
            >
              <View
                style={{
                  width: 6,
                  height: 6,
                  borderRadius: 3,
                  flexShrink: 0,
                  backgroundColor: root().connected
                    ? C.success
                    : reconnecting() || connecting()
                      ? C.warning
                      : C.muted,
                }}
              />
              <Icon
                name={
                  root().kind === 'wsl' ? 'terminal' : root().kind === 'local' ? 'app' : 'globe'
                }
                size={13}
                color={root().connected ? C.secondary : C.muted}
              />
              <Text
                style={[
                  {
                    flex: 1,
                    minWidth: 0,
                    fontSize: fontSizes.body,
                    fontWeight: isSelected() ? fontWeights.medium : fontWeights.regular,
                    color: root().connected || canActivateOfflineWsl() ? C.text : C.muted,
                  },
                  { numberOfLines: 1 },
                ]}
              >
                {displayName()}
              </Text>
              <If when={statusLabel() !== null}>
                <Text
                  style={[
                    { ...menuDetailTextStyle, color: C.muted, flexShrink: 0 },
                    { numberOfLines: 1 },
                  ]}
                >
                  {statusLabel()}
                </Text>
              </If>
              <If
                when={
                  statusLabel() === null &&
                  !isSelected() &&
                  props.badgeForRoot?.(root().rootId) != null
                }
              >
                <View
                  style={{
                    width: 6,
                    height: 6,
                    borderRadius: 3,
                    flexShrink: 0,
                    backgroundColor:
                      props.badgeForRoot?.(root().rootId) === 'unread' ? C.accent : C.secondary,
                  }}
                />
              </If>
              <If when={isSelected()}>
                <Icon name="check" size={14} color={C.accentText} />
              </If>
            </Button>
          );
        }}
      </Each>
    </Popover>
  );
}

export function SettingsComputerSwitcher(props: {
  roots: () => readonly RootInfo[];
  wslEnvs: () => readonly WslEnvironmentInfo[];
  activeRootId: () => string | null;
  activatingDistro: () => string | null;
  onSelectRoot: (rootId: string) => void;
  onActivateWsl: (distro: string) => void;
}) {
  return (
    <ComputerSwitcher
      {...props}
      sidebar
      title={tr('Settings')}
      testID="settings-computer-switcher"
    />
  );
}
