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

import { Text, View, signal, windowSize } from 'nsh';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  SegmentedControl,
  darkBackground,
  resolveControlStyle,
  resolveDisabledStyle,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveSecondaryTextStyle,
  resolveSidebarSelectedRowStyle,
  resolveThemeNominalRadius,
  resolveTitleTextStyle,
  sidebarSelectedUsesSheet,
  useResolvedTheme,
} from '@maka-agent/ui';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { Icon } from './Icon';
import { InteractionAction } from './InteractionComposer';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { HeroMark } from './QuickBar';
import { tr } from './locale';
import { modalInputStyle } from './SettingsField';
import { SettingsButton, SettingsConsentCheck } from './SettingsPage';
import {
  defaultConnectionMethod,
  prepareComputerConnection,
  type ComputerConnection,
  type ConnectionMethod,
} from './computerConnection';
import type { ProjectCheckout, RootInfo, WslEnvironmentInfo } from './scopedRoots';
import { errorText, renderText } from './text';

export function SidebarNavRow(props: {
  icon: Parameters<typeof Icon>[0]['name'];
  label: string;
  accessibilityLabel?: string;
  selected?: boolean;
  disabled?: boolean;
  onPress(): void;
}) {
  const theme = () => useResolvedTheme();
  const interactionBgs = () => {
    const t = theme();
    if (props.selected && sidebarSelectedUsesSheet(t)) {
      const sheetBg = t.surfaces.sheet.background;
      return {
        rest: sheetBg,
        hover: resolveOpaqueLayer(t.surfaces.sheet.states.hover, sheetBg),
        press: resolveOpaqueLayer(t.surfaces.sheet.states.press, sheetBg),
        hoverStyleBg: resolveOpaqueLayer(t.surfaces.sheet.states.hover, sheetBg),
        pressStyleBg: resolveOpaqueLayer(t.surfaces.sheet.states.press, sheetBg),
      };
    }
    const canvasBg = t.surfaces.canvas.background;
    if (props.selected) {
      const selStyle = resolveSidebarSelectedRowStyle(t);
      const selOpaque = resolveOpaqueLayer(selStyle.backgroundColor, canvasBg);
      const hoverStyleBg = t.terminal
        ? selStyle.backgroundColor
        : t.surfaces.canvas.states.selected;
      const pressStyleBg = t.terminal ? t.colors.pressed : t.surfaces.canvas.states.press;
      return {
        rest: selOpaque,
        hover: resolveOpaqueLayer(hoverStyleBg, canvasBg),
        press: resolveOpaqueLayer(pressStyleBg, canvasBg),
        hoverStyleBg,
        pressStyleBg,
      };
    }
    const hoverStyleBg = t.surfaces.canvas.states.hover;
    const pressStyleBg = t.surfaces.canvas.states.press;
    return {
      rest: canvasBg,
      hover: resolveOpaqueLayer(hoverStyleBg, canvasBg),
      press: resolveOpaqueLayer(pressStyleBg, canvasBg),
      hoverStyleBg,
      pressStyleBg,
    };
  };
  const rowFg = () => {
    const t = theme();
    const bgs = interactionBgs();
    const usesSheet = Boolean(props.selected && sidebarSelectedUsesSheet(t));
    const raw = usesSheet
      ? t.surfaces.sheet.foregrounds.text
      : props.selected || t.terminal
        ? t.surfaces.canvas.foregrounds.text
        : t.surfaces.canvas.foregrounds.secondary;
    return resolveReadableToneAcross(raw, [bgs.rest, bgs.hover, bgs.press], {
      dark: darkBackground(bgs.rest),
      highContrast: t.highContrast,
    });
  };
  return (
    <Button
      emphasis="bare"
      surface="canvas"
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      selected={props.selected}
      disabled={props.disabled}
      onPress={props.onPress}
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
        backgroundColor: 'transparent',
        ...(props.selected ? resolveSidebarSelectedRowStyle(theme()) : {}),
      }}
      hoverStyle={{ backgroundColor: interactionBgs().hoverStyleBg }}
      activeStyle={{ backgroundColor: interactionBgs().pressStyleBg }}
      focusStyle={resolveFocusRingStyle(theme())}
      disabledStyle={resolveDisabledStyle(theme())}
    >
      <Icon name={props.icon} size={16} color={rowFg()} filled={props.selected} />
      <Text
        style={[
          {
            fontSize: FONT_SIZES.body,
            lineHeight: 20,
            fontWeight: props.selected ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
            color: rowFg(),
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

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function wslStateCaption(env: WslEnvironmentInfo): string {
  switch (env.state) {
    case 'connecting':
      switch (env.progressPhase) {
        case 'probing':
          return tr('Checking WSL…');
        case 'downloading': {
          const done = env.receivedBytes ?? 0;
          const total = env.totalBytes;
          if (total && total > 0) {
            const pct = Math.min(100, Math.round((done / total) * 100));
            return `${tr('Downloading Maka runtime…')} ${pct}% (${formatBytes(done)} / ${formatBytes(total)})`;
          }
          if (done > 0) {
            return `${tr('Downloading Maka runtime…')} (${formatBytes(done)})`;
          }
          return tr('Downloading Maka runtime…');
        }
        case 'installing':
          return tr('Installing Maka runtime…');
        case 'bootstrapping':
          return tr('Initializing WSL environment…');
        default:
          return tr('Starting WSL Host…');
      }
    case 'reconnecting':
      return tr('Reconnecting…');
    case 'connected':
      return tr('Connected');
    case 'error':
      return env.lastError ?? tr('Offline');
    case 'standby':
      return '';
  }
}

export function WslActivationPanel(props: {
  distro: string;
  environment(): WslEnvironmentInfo | undefined;
  error(): string | null;
  retry(): void;
  backToWindows(): void;
}) {
  const theme = () => useResolvedTheme();
  const bodyStyle = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const panelTone = (role: 'danger' | 'secondary' | 'accentText') => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    return resolveReadableToneAcross(
      t.colors[role],
      [bg, resolveOpaqueLayer(t.states.hover, bg), resolveOpaqueLayer(t.states.press, bg)],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  const statusLine = () => {
    const env = props.environment();
    if (env) {
      const caption = wslStateCaption(env);
      if (caption.length > 0) return caption;
    }
    return tr('Starting WSL Host…');
  };

  return (
    <View
      style={{
        flex: 1,
        alignItems: 'center',
        justifyContent: 'center',
        padding: 24,
        gap: 12,
      }}
    >
      <Icon
        name="terminal"
        size={24}
        color={props.error() ? panelTone('danger') : panelTone('secondary')}
      />
      <Text
        style={{
          fontSize: FONT_SIZES.title,
          fontWeight: FONT_WEIGHTS.semibold,
          color: theme().colors.text,
        }}
      >
        {props.distro}
      </Text>
      <Text
        class={theme().terminal ? undefined : 'text-pretty'}
        style={[
          {
            ...bodyStyle(),
            color: props.error() ? panelTone('danger') : panelTone('secondary'),
            textAlign: 'center',
            maxWidth: 440,
          },
          { userSelect: 'text' },
        ]}
      >
        {props.error() ?? statusLine()}
      </Text>
      <If when={props.error() !== null}>
        <View style={{ flexDirection: 'row', gap: 8, paddingTop: 4 }}>
          <Button
            emphasis="quiet"
            accessibilityLabel={tr('Retry')}
            onPress={props.retry}
            style={resolveControlStyle(theme())}
            focusStyle={resolveFocusRingStyle(theme())}
            disabledStyle={resolveDisabledStyle(theme())}
          >
            <Text style={{ ...bodyStyle(), color: panelTone('accentText') }}>{tr('Retry')}</Text>
          </Button>
          <Button
            emphasis="quiet"
            accessibilityLabel={tr('Back to Windows')}
            onPress={props.backToWindows}
            style={resolveControlStyle(theme())}
            focusStyle={resolveFocusRingStyle(theme())}
            disabledStyle={resolveDisabledStyle(theme())}
          >
            <Text style={{ ...bodyStyle(), color: panelTone('secondary') }}>
              {tr('Back to Windows')}
            </Text>
          </Button>
        </View>
      </If>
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
  const theme = () => useResolvedTheme();
  const isCompact = () => windowSize().height < 480;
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
      <HeroMark size={isCompact() ? 36 : 56} />
      <View style={{ alignItems: 'center', gap: 4, maxWidth: 400 }}>
        <Text
          style={{
            ...resolveTitleTextStyle(theme()),
            color: theme().colors.text,
            textAlign: 'center',
          }}
        >
          {props.root?.name ?? tr('Computers')}
        </Text>
        <If when={props.checkout}>
          <Text
            style={[
              {
                fontSize: FONT_SIZES.small,
                lineHeight: 16,
                color: resolveReadableToneForeground(
                  theme().colors.muted,
                  theme().surfaces.panel.background,
                  theme(),
                ),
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
            (props.root?.kind === 'remote' || props.root?.kind === 'wsl') &&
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
  sshAvailable: boolean;
  connect(request: ComputerConnection): Promise<void>;
  close(): void;
}) {
  const theme = () => useResolvedTheme();
  const method = signal(defaultConnectionMethod(props.sshAvailable));
  const target = signal('');
  const copyModelConfig = signal(false);
  const id = signal('');
  const address = signal('');
  const bearer = signal('');
  const name = signal('');
  const busy = signal(false);
  const failure = signal('');
  const request = () =>
    prepareComputerConnection(
      method() === 'ssh'
        ? { method: 'ssh', input: { target: target(), copyModelConfig: copyModelConfig() } }
        : {
            method: 'server',
            input: {
              rootId: id(),
              endpoint: address(),
              bearer: bearer(),
              name: name(),
            },
          },
    );
  const selectMethod = (next: ConnectionMethod) => {
    if (busy() || next === method()) return;
    failure.set('');
    method.set(next);
  };

  const fieldStyle = () => modalInputStyle(busy());

  const sheetSecondary = () =>
    resolveReadableToneForeground(
      theme().colors.secondary,
      theme().surfaces.sheet.background,
      theme(),
    );
  const labelStyle = () => ({
    fontSize: FONT_SIZES.small,
    lineHeight: 16,
    fontWeight: FONT_WEIGHTS.medium,
    color: sheetSecondary(),
  });

  const connect = async () => {
    const input = request();
    if (!input || busy()) return;
    busy.set(true);
    failure.set('');
    try {
      await props.connect(input);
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
      <If when={props.sshAvailable}>
        <SegmentedControl
          size="sm"
          accessibilityLabel={tr('Connection method')}
          value={method()}
          disabled={busy()}
          onChange={(next) => selectMethod(next)}
          options={[
            { value: 'ssh', label: tr('SSH') },
            { value: 'server', label: tr('Direct WebSocket') },
          ]}
        />
      </If>
      <If
        when={method() === 'server'}
        else={
          <View style={{ gap: 12 }}>
            <Text style={{ ...resolveSecondaryTextStyle(theme()), color: sheetSecondary() }}>
              {tr('Use SSH to add a Linux computer to your Built-in Maka Server.')}
            </Text>
            <View style={{ gap: 4 }}>
              <Text style={labelStyle()}>{tr('SSH target')}</Text>
              <Input
                accessibilityLabel={tr('SSH target')}
                placeholder={tr('SSH alias or user@host')}
                autoCapitalize="none"
                autoComplete="off"
                readonly={busy()}
                value={target()}
                onChange={({ value }) => target.set(value)}
                onSubmit={() => void connect()}
                style={fieldStyle()}
                focusStyle={{ borderColor: theme().colors.accent }}
              />
            </View>
            <SettingsConsentCheck
              label={tr('Copy local model configuration and API keys to this computer')}
              checked={copyModelConfig()}
              disabled={busy()}
              onChange={() => copyModelConfig.set(!copyModelConfig())}
            />
          </View>
        }
      >
        <View style={{ gap: 12 }}>
          <View style={{ gap: 4 }}>
            <Text style={labelStyle()}>{tr('Computer name')}</Text>
            <Input
              accessibilityLabel={tr('Computer name')}
              readonly={busy()}
              value={name()}
              onChange={({ value }) => name.set(value)}
              style={fieldStyle()}
              focusStyle={{ borderColor: theme().colors.accent }}
            />
          </View>
          <View style={{ gap: 4 }}>
            <Text style={labelStyle()}>{tr('Root ID')}</Text>
            <Input
              accessibilityLabel={tr('Root ID')}
              readonly={busy()}
              value={id()}
              onChange={({ value }) => id.set(value)}
              style={fieldStyle()}
              focusStyle={{ borderColor: theme().colors.accent }}
            />
          </View>
          <View style={{ gap: 4 }}>
            <Text style={labelStyle()}>{tr('WebSocket endpoint')}</Text>
            <Input
              accessibilityLabel={tr('WebSocket endpoint')}
              placeholder="wss://…"
              autoCapitalize="none"
              readonly={busy()}
              value={address()}
              onChange={({ value }) => address.set(value)}
              style={fieldStyle()}
              focusStyle={{ borderColor: theme().colors.accent }}
            />
          </View>
          <View style={{ gap: 4 }}>
            <Text style={labelStyle()}>{tr('Access token')}</Text>
            <Input
              accessibilityLabel={tr('Access token')}
              masked
              autoComplete="off"
              readonly={busy()}
              value={bearer()}
              onChange={({ value }) => bearer.set(value)}
              onSubmit={() => void connect()}
              style={fieldStyle()}
              focusStyle={{ borderColor: theme().colors.accent }}
            />
          </View>
        </View>
      </If>
      <If when={failure()}>
        <Text
          role="alert"
          style={{
            fontSize: FONT_SIZES.secondary,
            lineHeight: 20,
            color: resolveReadableToneForeground(
              theme().colors.danger,
              theme().surfaces.sheet.background,
              theme(),
            ),
          }}
        >
          {failure()}
        </Text>
      </If>
      <If when={method() === 'ssh' && failure().includes('Host key verification failed')}>
        <Text style={{ ...resolveSecondaryTextStyle(theme()), color: sheetSecondary() }}>
          {tr(
            'First time connecting? Verify the host key with SSH in a terminal, and unlock your key in your SSH agent.',
          )}
        </Text>
      </If>
      <DialogFooter>
        <SettingsButton label={tr('Cancel')} tone="quiet" disabled={busy()} onPress={props.close} />
        <SettingsButton
          label={busy() ? tr('Connecting…') : tr('Connect computer')}
          tone="primary"
          disabled={request() === null || busy()}
          onPress={() => void connect()}
        />
      </DialogFooter>
    </ModalDialog>
  );
}
