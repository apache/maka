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
  FONT_SIZES,
  FONT_WEIGHTS,
  IconButton,
  darkBackground,
  resolveDisabledStyle,
  resolveFloatingSurfaceStyle,
  resolveFocusRingStyle,
  resolveMenuDetailTextStyle,
  resolveMenuLabelStyle,
  resolveMenuSeparatorStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveSecondaryTextStyle,
  resolveSelectedRowStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';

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

function useFloatingTone() {
  const theme = () => useResolvedTheme();
  return (role: 'text' | 'secondary' | 'muted' | 'accentText' | 'danger' | 'warning') => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    const raw =
      role === 'danger' || role === 'warning'
        ? t.colors[role]
        : t.surfaces.floating.foregrounds[role];
    return resolveReadableToneAcross(
      raw,
      [
        bg,
        resolveOpaqueLayer(t.surfaces.floating.states.hover, bg),
        resolveOpaqueLayer(t.surfaces.floating.states.press, bg),
        resolveOpaqueLayer(t.surfaces.floating.states.selected, bg),
      ],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
}

function disconnectedRootStatus(
  root: RootInfo,
  reconnecting: boolean,
  connecting: boolean,
): { label: string; tone: 'warning' | 'danger' | 'muted' } {
  if (reconnecting) return { label: tr('Reconnecting…'), tone: 'warning' };
  if (connecting) return { label: tr('Connecting…'), tone: 'warning' };
  switch (root.serverConnectFailure) {
    case 'localAccessBlocked':
    case 'accessDenied':
    case 'serverRevoked':
    case 'serverNotAuthorized':
      return { label: tr('Access denied'), tone: 'danger' };
    case 'noNativeRoute':
      return { label: tr('No route'), tone: 'warning' };
    case 'timedOut':
    case 'handshakeFailed':
    case 'unknown':
      return { label: tr('Unreachable'), tone: 'warning' };
    default:
      return { label: tr('Offline'), tone: 'muted' };
  }
}

export function WslComputerRow(props: {
  env: WslEnvironmentInfo;
  activating?: boolean;
  disabled?: boolean;
  onPress(): void;
}) {
  const theme = () => useResolvedTheme();
  const floatingTone = useFloatingTone();
  const caption = () => (props.activating ? tr('Connecting…') : wslStateCaption(props.env));
  const isError = () => !props.activating && props.env.state === 'error';
  const dotColor = () =>
    isError()
      ? theme().colors.danger
      : props.activating || props.env.state === 'connecting' || props.env.state === 'reconnecting'
        ? theme().colors.warning
        : theme().colors.muted;
  return (
    <Button
      emphasis="subtle"
      accessibilityLabel={caption() ? `${props.env.distro} · ${caption()}` : props.env.distro}
      disabled={props.disabled}
      onPress={props.onPress}
      style={{
        minHeight: 32,
        paddingHorizontal: 8,
        paddingVertical: 6,
        borderRadius: resolveThemeNominalRadius(theme(), 8),
        flexDirection: 'row',
        alignItems: 'flex-start',
        justifyContent: 'flex-start',
        gap: 8,
      }}
      focusStyle={resolveFocusRingStyle(theme())}
      disabledStyle={resolveDisabledStyle(theme())}
    >
      <View
        style={{ height: 20, flexDirection: 'row', alignItems: 'center', gap: 8, flexShrink: 0 }}
      >
        <View style={{ width: 6, height: 6, borderRadius: 3, backgroundColor: dotColor() }} />
        <Icon name="terminal" size={13} color={floatingTone('secondary')} />
      </View>
      <View style={{ flex: 1, minWidth: 0 }}>
        <Text
          style={[
            {
              fontSize: FONT_SIZES.body,
              lineHeight: 20,
              color: theme().surfaces.floating.foregrounds.text,
            },
            { numberOfLines: 1, textOverflow: 'ellipsis' },
          ]}
        >
          {props.env.distro}
        </Text>
        <If when={caption().length > 0}>
          <Text
            style={[
              {
                ...resolveMenuDetailTextStyle(theme()),
                color: isError() ? floatingTone('danger') : floatingTone('muted'),
              },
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
  const theme = () => useResolvedTheme();
  const floatingTone = useFloatingTone();
  const isTouch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
  const canvasTriggerTone = (active: boolean) => {
    const t = theme();
    const bg = t.surfaces.canvas.background;
    const canvasDark = darkBackground(bg);
    const raw = active
      ? t.surfaces.canvas.foregrounds.accentText
      : t.surfaces.canvas.foregrounds.muted;
    return resolveReadableToneAcross(
      raw,
      [
        bg,
        resolveOpaqueLayer(t.surfaces.canvas.states.hover, bg),
        resolveOpaqueLayer(t.surfaces.canvas.states.press, bg),
        resolveOpaqueLayer(t.surfaces.canvas.states.selected, bg),
      ],
      { dark: canvasDark, highContrast: t.highContrast },
    );
  };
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
        ...resolveFloatingSurfaceStyle(theme()),
        width: 260,
        padding: 4,
        gap: 2,
      }}
      trigger={
        <Button
          emphasis="subtle"
          surface="canvas"
          testID="computer-filter-trigger"
          accessibilityLabel={
            activeFilterRoot()
              ? activeFilterRoot()!.kind === 'local'
                ? tr('This computer')
                : activeFilterRoot()!.name
              : tr('Computers')
          }
          tooltip={
            activeFilterRoot()
              ? activeFilterRoot()!.kind === 'local'
                ? tr('This computer')
                : activeFilterRoot()!.name
              : tr('Computers')
          }
          tooltipPlacement="bottom"
          selected={open() || activeFilterRoot() !== null}
          style={{
            ...sidebarTitleButtonStyle(),
            paddingHorizontal: 0,
            paddingVertical: 0,
            backgroundColor:
              open() || activeFilterRoot()
                ? theme().surfaces.canvas.states.selected
                : 'transparent',
          }}
          focusStyle={resolveFocusRingStyle(theme())}
          disabledStyle={resolveDisabledStyle(theme())}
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
              color={canvasTriggerTone(activeFilterRoot() !== null)}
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
                  backgroundColor:
                    attentionTone() === 'warning' ? theme().colors.warning : theme().colors.accent,
                }}
              />
            </If>
          </View>
        </Button>
      }
    >
      <Text style={resolveMenuLabelStyle(theme())}>{tr('Computers')}</Text>
      <Button
        emphasis="subtle"
        accessibilityLabel={tr('All')}
        selected={props.fleet.computerFilter() === null}
        onPress={() => {
          props.fleet.setComputerFilter(null);
          open.set(false);
        }}
        style={{
          height: 32,
          minHeight: 32,
          paddingHorizontal: 8,
          paddingVertical: 0,
          borderRadius: resolveThemeNominalRadius(theme(), 8),
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'flex-start',
          gap: 8,
          ...(props.fleet.computerFilter() === null
            ? resolveSelectedRowStyle(theme(), 'floating')
            : {}),
        }}
      >
        <Icon
          name="globe"
          size={14}
          color={
            props.fleet.computerFilter() === null ? floatingTone('text') : floatingTone('secondary')
          }
        />
        <Text
          style={{
            flex: 1,
            ...resolveSecondaryTextStyle(theme()),
            fontWeight:
              props.fleet.computerFilter() === null ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
            color: floatingTone('text'),
          }}
        >
          {tr('All')}
        </Text>
        <If when={props.fleet.computerFilter() === null}>
          <Icon name="check" size={14} color={floatingTone('accentText')} />
        </If>
      </Button>

      <View style={resolveMenuSeparatorStyle(theme())} />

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
          const disconnectedStatus = () =>
            disconnectedRootStatus(root(), reconnecting(), connecting());
          const statusLabel = () => {
            const r = root();
            if (r.connected) {
              if (r.kind === 'remote' && r.rttMs != null) {
                const mode = r.state === 'relay' ? tr('Relay') : tr('Direct');
                return `${mode} · ${r.rttMs} ms`;
              }
              return null;
            }
            return disconnectedStatus().label;
          };
          const statusDotColor = () => {
            if (root().connected) return theme().colors.success;
            const tone = disconnectedStatus().tone;
            if (tone === 'danger') return theme().colors.danger;
            if (tone === 'warning') return theme().colors.warning;
            return theme().colors.muted;
          };
          const statusTextColor = () => {
            if (root().connected) return floatingTone('muted');
            const tone = disconnectedStatus().tone;
            if (tone === 'danger') return floatingTone('danger');
            if (tone === 'warning') return floatingTone('warning');
            return floatingTone('muted');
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
                borderRadius: resolveThemeNominalRadius(theme(), 8),
                ...(isSelected()
                  ? resolveSelectedRowStyle(theme(), 'floating')
                  : hovered()
                    ? { backgroundColor: theme().surfaces.floating.states.hover }
                    : {}),
              }}
            >
              <Button
                emphasis="bare"
                accessibilityLabel={
                  statusLabel() ? `${displayName()} · ${statusLabel()}` : displayName()
                }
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
                  minHeight: 32,
                  paddingHorizontal: 8,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(theme(), 8),
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'flex-start',
                  gap: 8,
                }}
                focusStyle={resolveFocusRingStyle(theme())}
              >
                <View
                  style={{
                    width: 6,
                    height: 6,
                    borderRadius: 3,
                    flexShrink: 0,
                    backgroundColor: statusDotColor(),
                  }}
                />
                <Text
                  style={[
                    {
                      flex: 1,
                      minWidth: 0,
                      fontSize: FONT_SIZES.body,
                      fontWeight: isSelected() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                      color:
                        root().connected || root().mirrored
                          ? floatingTone('text')
                          : floatingTone('muted'),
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
                        ...resolveMenuDetailTextStyle(theme()),
                        color: statusTextColor(),
                        fontVariant: ['tabular-nums'],
                        flexShrink: 0,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {statusLabel()}
                  </Text>
                </If>
                <If when={isSelected()}>
                  <Icon name="check" size={14} color={floatingTone('accentText')} />
                </If>
              </Button>
              <If
                when={
                  (canRooms() || canSettings() || canUpdate()) &&
                  (hovered() || isTouch() || theme().terminal)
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
                      size="sm"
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
                      size="sm"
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
                      size="sm"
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
          height: theme().geometry.lineWidth,
          backgroundColor: theme().colors.lineSoft,
          marginVertical: 4,
          marginHorizontal: 4,
        }}
      />

      <If when={hasMirrored() && Boolean(props.fleet.searchAcrossComputers)}>
        <Button
          emphasis="subtle"
          accessibilityLabel={tr('Search across computers')}
          onPress={() => {
            open.set(false);
            props.fleet.searchAcrossComputers?.();
          }}
          style={{
            height: 30,
            minHeight: 30,
            paddingHorizontal: 8,
            paddingVertical: 0,
            borderRadius: resolveThemeNominalRadius(theme(), 8),
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'flex-start',
            gap: 8,
          }}
          focusStyle={resolveFocusRingStyle(theme())}
        >
          <Icon name="search" size={14} color={floatingTone('secondary')} />
          <Text style={{ fontSize: FONT_SIZES.body, color: floatingTone('secondary'), flex: 1 }}>
            {tr('Search across computers')}
          </Text>
        </Button>
      </If>
      <If when={Boolean(props.fleet.connectComputer)}>
        <Button
          emphasis="subtle"
          accessibilityLabel={tr('Connect computer')}
          onPress={() => {
            open.set(false);
            props.fleet.connectComputer?.();
          }}
          style={{
            height: 30,
            minHeight: 30,
            paddingHorizontal: 8,
            paddingVertical: 0,
            borderRadius: resolveThemeNominalRadius(theme(), 8),
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'flex-start',
            gap: 8,
          }}
          focusStyle={resolveFocusRingStyle(theme())}
        >
          <Icon name="plus" size={14} color={floatingTone('secondary')} />
          <Text style={{ fontSize: FONT_SIZES.body, color: floatingTone('secondary'), flex: 1 }}>
            {tr('Connect computer')}
          </Text>
        </Button>
      </If>
      <Button
        emphasis="subtle"
        accessibilityLabel={tr('Maka Server')}
        onPress={() => {
          open.set(false);
          props.fleet.openRemoteSettings();
        }}
        style={{
          height: 30,
          minHeight: 30,
          paddingHorizontal: 8,
          paddingVertical: 0,
          borderRadius: resolveThemeNominalRadius(theme(), 8),
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'flex-start',
          gap: 8,
        }}
        focusStyle={resolveFocusRingStyle(theme())}
      >
        <Icon name="settings" size={14} color={floatingTone('secondary')} />
        <Text style={{ fontSize: FONT_SIZES.body, color: floatingTone('secondary'), flex: 1 }}>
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
  const theme = () => useResolvedTheme();
  const floatingTone = useFloatingTone();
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
    if (props.activatingDistro()) return theme().colors.warning;
    const root = activeRoot();
    if (!root) return theme().colors.muted;
    if (root.connected) return theme().colors.success;
    return root.state === 'reconnecting' || root.connecting
      ? theme().colors.warning
      : theme().colors.muted;
  };

  const activeIcon = () => {
    if (props.activatingDistro()) return 'terminal' as const;
    const root = activeRoot();
    if (root?.kind === 'wsl') return 'terminal' as const;
    if (root?.kind === 'local') return 'app' as const;
    return 'globe' as const;
  };

  const triggerBgs = () => {
    const t = theme();
    if (props.sidebar) {
      const sheetBg = t.surfaces.sheet.background;
      return {
        rest: sheetBg,
        hover: resolveOpaqueLayer(t.surfaces.sheet.states.hover, sheetBg),
        press: resolveOpaqueLayer(t.surfaces.sheet.states.press, sheetBg),
        open: resolveOpaqueLayer(t.surfaces.sheet.states.selected, sheetBg),
      };
    }
    const panelBg = t.surfaces.panel.background;
    const restBg = resolveOpaqueLayer(t.states.hover, panelBg);
    return {
      rest: restBg,
      hover: resolveOpaqueLayer(t.surfaces.panel.states.hover, restBg),
      press: resolveOpaqueLayer(t.surfaces.panel.states.press, restBg),
      open: resolveOpaqueLayer(t.surfaces.panel.states.selected, panelBg),
    };
  };

  const triggerTone = (role: 'text' | 'secondary' | 'muted') => {
    const t = theme();
    const bgs = triggerBgs();
    const raw = props.sidebar
      ? t.surfaces.sheet.foregrounds[role]
      : t.surfaces.panel.foregrounds[role];
    return resolveReadableToneAcross(raw, [bgs.rest, bgs.hover, bgs.press, bgs.open], {
      dark: darkBackground(bgs.rest),
      highContrast: t.highContrast,
    });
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
        ...resolveFloatingSurfaceStyle(theme()),
        width: 260,
        padding: 4,
        gap: 2,
      }}
      trigger={
        <Button
          emphasis="bare"
          testID={props.testID ?? 'computer-switcher'}
          accessibilityLabel={tr('{title} on {computer}', {
            title: props.title,
            computer: activeLabel(),
          })}
          tooltip={tr('{title} on {computer}', {
            title: props.title,
            computer: activeLabel(),
          })}
          selected={open()}
          style={{
            height: props.sidebar ? 32 : 26,
            minHeight: props.sidebar ? 32 : 26,
            paddingHorizontal: 8,
            paddingVertical: 0,
            maxWidth: props.sidebar ? '100%' : 240,
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'flex-start',
            gap: 6,
            borderRadius: resolveThemeNominalRadius(theme(), CONTROL_RADIUS),
            backgroundColor: open() ? triggerBgs().open : triggerBgs().rest,
          }}
          hoverStyle={{ backgroundColor: triggerBgs().hover }}
          activeStyle={{ backgroundColor: triggerBgs().press }}
          focusStyle={resolveFocusRingStyle(theme())}
          disabledStyle={resolveDisabledStyle(theme())}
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
          <Icon
            name={activeIcon()}
            size={props.sidebar ? 15 : 13}
            color={triggerTone('secondary')}
          />
          <Text
            style={[
              {
                ...resolveMenuDetailTextStyle(theme()),
                ...(props.sidebar ? { flexGrow: 1, fontSize: FONT_SIZES.secondary } : {}),
                fontWeight: FONT_WEIGHTS.medium,
                color: triggerTone('text'),
                flexShrink: 1,
                minWidth: 0,
              },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {activeLabel()}
          </Text>
          <Icon name="down" size={13} color={triggerTone('muted')} />
        </Button>
      }
    >
      <Text style={resolveMenuLabelStyle(theme())}>{tr('Computers')}</Text>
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
          const disconnectedStatus = () =>
            disconnectedRootStatus(root(), reconnecting(), connecting());
          const statusLabel = () => {
            if (root().connected) return null;
            return disconnectedStatus().label;
          };
          const statusDotColor = () => {
            if (root().connected) return theme().colors.success;
            const tone = disconnectedStatus().tone;
            if (tone === 'danger') return theme().colors.danger;
            if (tone === 'warning') return theme().colors.warning;
            return theme().colors.muted;
          };
          const statusTextColor = () => {
            const tone = disconnectedStatus().tone;
            if (tone === 'danger') return floatingTone('danger');
            if (tone === 'warning') return floatingTone('warning');
            return floatingTone('muted');
          };
          const displayName = () => (root().kind === 'local' ? tr('This computer') : root().name);

          return (
            <Button
              emphasis="subtle"
              accessibilityLabel={
                statusLabel() ? `${displayName()} · ${statusLabel()}` : displayName()
              }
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
                minHeight: 32,
                paddingHorizontal: 8,
                paddingVertical: 0,
                borderRadius: resolveThemeNominalRadius(theme(), 8),
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'flex-start',
                gap: 8,
                ...(isSelected() ? resolveSelectedRowStyle(theme(), 'floating') : {}),
              }}
              focusStyle={resolveFocusRingStyle(theme())}
              disabledStyle={resolveDisabledStyle(theme())}
            >
              <View
                style={{
                  width: 6,
                  height: 6,
                  borderRadius: 3,
                  flexShrink: 0,
                  backgroundColor: statusDotColor(),
                }}
              />
              <Icon
                name={
                  root().kind === 'wsl' ? 'terminal' : root().kind === 'local' ? 'app' : 'globe'
                }
                size={13}
                color={root().connected ? floatingTone('secondary') : floatingTone('muted')}
              />
              <Text
                style={[
                  {
                    flex: 1,
                    minWidth: 0,
                    fontSize: FONT_SIZES.body,
                    fontWeight: isSelected() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                    color:
                      root().connected || canActivateOfflineWsl()
                        ? floatingTone('text')
                        : floatingTone('muted'),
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
                      ...resolveMenuDetailTextStyle(theme()),
                      color: statusTextColor(),
                      flexShrink: 0,
                    },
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
                      props.badgeForRoot?.(root().rootId) === 'unread'
                        ? theme().colors.accent
                        : theme().colors.secondary,
                  }}
                />
              </If>
              <If when={isSelected()}>
                <Icon name="check" size={14} color={floatingTone('accentText')} />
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
