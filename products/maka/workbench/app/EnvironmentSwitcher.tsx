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
import { Menu, MenuItem } from 'nsh/base';
import { Icon } from './Icon';
import { tr } from './locale';
import type { WslEnvironmentInfo } from './scopedRoots';
import {
  Button,
  C,
  bodyTextStyle,
  captionTextStyle,
  controlDisabledStyle,
  controlHoverStyle,
  controlStyle,
  floatingStyle,
  fontSizes,
  fontWeights,
  layered,
  menuRowHoverStyle,
  menuRowStyle,
  quietActiveStyle,
  quietFocusStyle,
  radius,
} from './ui';
import { holdSidebarHover } from './Workbench';

const ROW_HEIGHT = platform.idiom === 'terminal' ? 32 : 34;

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

export function EnvironmentSwitcher(props: {
  environments(): readonly WslEnvironmentInfo[];
  activeDistro(): string | null;
  activating(): string | null;
  selectWindows(): void;
  selectWsl(distro: string): void;
}) {
  const currentDistro = () => props.activating() ?? props.activeDistro();
  const isWsl = () => currentDistro() !== null;
  const label = () => currentDistro() ?? 'Windows';
  const menuOpen = signal(false);
  holdSidebarHover(menuOpen);

  return (
    <View style={{ paddingHorizontal: 10, paddingTop: 6, paddingBottom: 2 }}>
      <Menu
        align="start"
        offset={4}
        margin={8}
        popupStyle={{ ...floatingStyle(), minWidth: 220 }}
        onOpenChange={({ open }) => menuOpen.set(open)}
        trigger={
          <Button
            testID="environment-switcher"
            accessibilityLabel={tr('Switch environment')}
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 8,
              height: ROW_HEIGHT,
              paddingHorizontal: 8,
              borderRadius: radius(8),
              backgroundColor: 'transparent',
            }}
            hoverStyle={
              platform.idiom === 'terminal'
                ? { backgroundColor: C.pressed }
                : { backgroundColor: layered(C.chrome, 'quiet') }
            }
            activeStyle={quietActiveStyle()}
            focusStyle={quietFocusStyle()}
          >
            <Icon name={isWsl() ? 'terminal' : 'app'} size={15} color={C.secondary} />
            <Text
              style={[
                {
                  flex: 1,
                  minWidth: 0,
                  fontSize: fontSizes.body,
                  fontWeight: fontWeights.medium,
                  color: C.text,
                },
                { numberOfLines: 1 },
              ]}
            >
              {label()}
            </Text>
            <Icon name="down" size={14} color={C.muted} />
          </Button>
        }
      >
        <MenuItem
          accessibilityLabel="Windows"
          onSelect={props.selectWindows}
          style={menuRowStyle()}
          hoverStyle={menuRowHoverStyle()}
          focusStyle={menuRowHoverStyle()}
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flex: 1 }}>
            <Icon name="app" size={14} color={C.secondary} />
            <Text style={{ ...captionTextStyle, color: C.text, flex: 1 }}>Windows</Text>
            <If when={!isWsl()}>
              <Icon name="check" size={14} color={C.accentText} />
            </If>
          </View>
        </MenuItem>
        <Each of={props.environments()} key={(env) => env.distro}>
          {(env) => {
            const unsupported = () => env().wslVersion === 1;
            const selected = () => currentDistro() === env().distro;
            const statusHint = () => {
              if (unsupported()) return tr('WSL 1 (unsupported)');
              const state = env().state;
              if (state === 'connecting') return tr('Connecting…');
              if (state === 'reconnecting') return tr('Reconnecting…');
              return '';
            };
            return (
              <MenuItem
                accessibilityLabel={env().distro}
                disabled={unsupported()}
                onSelect={() => {
                  if (!unsupported()) props.selectWsl(env().distro);
                }}
                style={menuRowStyle()}
                hoverStyle={menuRowHoverStyle()}
                focusStyle={menuRowHoverStyle()}
              >
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flex: 1 }}>
                  <Icon name="terminal" size={14} color={unsupported() ? C.muted : C.secondary} />
                  <Text
                    style={[
                      {
                        ...captionTextStyle,
                        color: unsupported() ? C.muted : C.text,
                        flex: 1,
                        minWidth: 0,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {env().distro}
                  </Text>
                  <If when={statusHint().length > 0}>
                    <Text style={{ ...captionTextStyle, color: C.muted }}>{statusHint()}</Text>
                  </If>
                  <If when={selected() && !unsupported()}>
                    <Icon name="check" size={14} color={C.accentText} />
                  </If>
                </View>
              </MenuItem>
            );
          }}
        </Each>
      </Menu>
    </View>
  );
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
