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
import { Input } from 'nsh/base';
import { Icon } from './Icon';
import { InteractionAction } from './InteractionComposer';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { HeroMark } from './QuickBar';
import { tr } from './locale';
import { SettingsConsentCheck } from './SettingsPage';
import {
  defaultConnectionMethod,
  prepareComputerConnection,
  sshRuntimeDependency,
  type ComputerConnection,
  type ConnectionMethod,
} from './computerConnection';
import type { ProjectCheckout, RootInfo, WslEnvironmentInfo } from './scopedRoots';
import { errorText, renderText } from './text';
import {
  Button,
  C,
  ViewSegment,
  ViewSegmentGroup,
  bodyTextStyle,
  captionTextStyle,
  compact,
  controlDisabledStyle,
  controlHoverStyle,
  controlStyle,
  fontSizes,
  fontWeights,
  inputBorderRadius,
  inputTextStyle,
  lineWidth,
  quietActiveStyle,
  quietFocusStyle,
  radius,
  selectedRowStyle,
  stateLayer,
  titleTextStyle,
} from './ui';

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
      <Icon name="terminal" size={24} color={props.error() ? C.danger : C.secondary} />
      <Text
        style={{
          fontSize: fontSizes.title,
          fontWeight: fontWeights.semibold,
          color: C.text,
        }}
      >
        {props.distro}
      </Text>
      <Text
        style={[
          {
            ...bodyTextStyle,
            color: props.error() ? C.danger : C.secondary,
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
            accessibilityLabel={tr('Retry')}
            onPress={props.retry}
            style={controlStyle()}
            hoverStyle={controlHoverStyle()}
            focusStyle={quietFocusStyle()}
            activeStyle={quietActiveStyle()}
            disabledStyle={controlDisabledStyle}
          >
            <Text style={{ ...bodyTextStyle, color: C.accentText }}>{tr('Retry')}</Text>
          </Button>
          <Button
            accessibilityLabel={tr('Back to Windows')}
            onPress={props.backToWindows}
            style={controlStyle()}
            hoverStyle={controlHoverStyle()}
            focusStyle={quietFocusStyle()}
            activeStyle={quietActiveStyle()}
            disabledStyle={controlDisabledStyle}
          >
            <Text style={{ ...bodyTextStyle, color: C.secondary }}>{tr('Back to Windows')}</Text>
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
  const method = signal(defaultConnectionMethod(props.sshAvailable));
  const target = signal('');
  const copyModelConfig = signal(false);
  const id = signal('');
  const address = signal('');
  const bearer = signal('');
  const name = signal('');
  const busy = signal(false);
  const failure = signal('');
  const showDependencyHelp = signal(false);
  const dependency = () => sshRuntimeDependency(method(), failure());
  const failureText = () => {
    const issue = dependency();
    return issue?.kind === 'library'
      ? tr('The SSH host is missing {library}.', { library: issue.library })
      : failure();
  };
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
    showDependencyHelp.set(false);
    method.set(next);
  };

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
    const input = request();
    if (!input || busy()) return;
    busy.set(true);
    failure.set('');
    showDependencyHelp.set(false);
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
        <ViewSegmentGroup accessibilityLabel={tr('Connection method')}>
          <ViewSegment
            label={tr('SSH')}
            selected={method() === 'ssh'}
            disabled={busy()}
            onPress={() => selectMethod('ssh')}
          />
          <ViewSegment
            label={tr('Maka Server')}
            selected={method() === 'server'}
            disabled={busy()}
            onPress={() => selectMethod('server')}
          />
        </ViewSegmentGroup>
      </If>
      <If
        when={method() === 'server'}
        else={
          <View style={{ gap: 12 }}>
            <Text style={{ ...captionTextStyle, color: C.secondary }}>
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
                focusStyle={{ borderColor: C.accent }}
              />
            </View>
            <Text style={{ ...captionTextStyle, color: C.secondary }}>
              {tr(
                'First time connecting? Verify the host key with SSH in a terminal, and unlock your key in your SSH agent.',
              )}
            </Text>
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
              focusStyle={{ borderColor: C.accent }}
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
              focusStyle={{ borderColor: C.accent }}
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
              focusStyle={{ borderColor: C.accent }}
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
              focusStyle={{ borderColor: C.accent }}
            />
          </View>
        </View>
      </If>
      <If when={failure()}>
        <Text
          role="alert"
          style={{
            fontSize: fontSizes.secondary,
            lineHeight: 20,
            color: C.danger,
          }}
        >
          {failureText()}
        </Text>
      </If>
      <If when={dependency()}>
        <If
          when={showDependencyHelp()}
          else={
            <View style={{ alignItems: 'flex-start' }}>
              <InteractionAction
                label={tr('Installation help')}
                onPress={() => showDependencyHelp.set(true)}
              />
            </View>
          }
        >
          <Text style={{ ...captionTextStyle, color: C.secondary }}>
            {dependency()?.kind === 'libc'
              ? tr(
                  'Use a Linux host with the required glibc version, or upgrade the SSH host’s Linux distribution.',
                )
              : tr(
                  'On the SSH host, install or update the system package that provides this library, then retry. Maka does not install system packages.',
                )}
          </Text>
        </If>
      </If>
      <DialogFooter>
        <InteractionAction label={tr('Cancel')} disabled={busy()} onPress={props.close} />
        <InteractionAction
          label={busy() ? tr('Connecting…') : dependency() ? tr('Retry') : tr('Connect computer')}
          primary
          disabled={request() === null || busy()}
          onPress={() => void connect()}
        />
      </DialogFooter>
    </ModalDialog>
  );
}
