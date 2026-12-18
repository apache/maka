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

import { TerminalView, type TerminalViewRef } from 'maka/host';
import { cleanup, computed, effect, inputAction, keymap, Scroll, signal, Text, View } from 'nsh';
import { appUpdater } from './appUpdater';
import { InlineCallout } from './Feedback';
import { Icon } from './Icon';
import { tr } from './locale';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { SettingsButton } from './SettingsPage';
import { mouseAction } from './terminalInput';
import { terminalStatus, type TerminalModel } from './terminalState';
import {
  Button,
  C,
  captionTextStyle,
  codeTextStyle,
  controlStyle,
  isDark,
  quietFocusStyle,
  textTooltip,
} from './ui';

function terminalPalette() {
  const dark = isDark();
  return {
    foreground: C.text,
    background: C.background,
    ansi: [
      dark ? C.pressed : C.text,
      C.danger,
      dark ? '#a3d7a5' : '#126333',
      C.warning,
      C.accentText,
      dark ? '#cf9ee8' : '#803599',
      dark ? '#8dd7d2' : '#076865',
      dark ? C.secondary : C.pressed,
      C.muted,
      ...(dark
        ? ['#ff9999', '#b3e5b0', '#f2cf86', '#9cbdff', '#dfb6f4', '#a6e8e3']
        : ['#a82031', '#087342', '#885400', '#125fc0', '#9b3280', '#006e79']),
      dark ? C.text : C.surface,
    ],
  };
}

export function Terminal(props: { model: TerminalModel; back(): void }) {
  const model = props.model;
  const confirmation = signal(false);
  const focused = signal(false);
  const palette = computed(terminalPalette);
  const result = () => model.entry().result;
  const ready = model.controllable;
  const message = () =>
    appUpdater.isInstalling()
      ? ''
      : model.error() ||
        (model.state() === 'unavailable' ? tr('Waiting for retained output…') : '');
  const output = () => {
    const value = result().output;
    if (!value) return '';
    return value.mode === 'pipes' ? value.stdout + value.stderr : value.scrollback + value.screen;
  };
  let view: TerminalViewRef | undefined;
  const focus = () => {
    if (!view || !model.focusRequested() || !ready()) return;
    model.focusRequested.set(false);
    view.focus();
  };
  effect(focus);
  effect(() => {
    if (focused()) return keymap.bind('ctrl+shift+space', () => view?.blur(), { when: 'always' });
  });
  cleanup(() => {
    view = undefined;
    model.present();
    model.release();
  });
  return (
    <View testID="terminal-body" style={{ flex: 1, minHeight: 0, gap: 4 }}>
      <If when={model.agentOwned()}>
        <View style={{ flexDirection: 'row', alignItems: 'center', flexShrink: 0, gap: 6 }}>
          <Button
            accessibilityLabel={tr('Back to Agent commands')}
            tooltip={textTooltip(() => tr('Back to Agent commands'))}
            onPress={props.back}
            style={controlStyle()}
            focusStyle={quietFocusStyle()}
          >
            <Icon name="back" size={14} color={C.muted} />
          </Button>
          <Text
            tooltip={textTooltip(() => result().cmd)}
            style={[
              { ...captionTextStyle, flex: 1, minWidth: 0, color: C.secondary },
              { numberOfLines: 1 },
            ]}
          >
            {result().cmd}
          </Text>
          <If when={model.canStop()}>
            <SettingsButton
              label={tr('Stop command…')}
              accessibilityLabel={tr('Stop command…')}
              tone="quiet"
              disabled={model.stopping()}
              onPress={() => confirmation.set(true)}
            />
          </If>
        </View>
      </If>
      <If
        when={Boolean(model.grid)}
        else={
          <Scroll style={{ flex: 1, minHeight: 0 }}>
            <View selectable>
              <Text style={{ ...codeTextStyle, color: C.text, userSelect: 'text' }}>
                {output()}
              </Text>
            </View>
          </Scroll>
        }
      >
        <TerminalView
          grid={model.grid!}
          ref={(node) => {
            view = node;
            model.present(() => node.refresh());
            focus();
          }}
          accessibilityLabel={tr('Terminal')}
          palette={palette()}
          readOnly={!ready()}
          onData={({ data }) => model.data(data)}
          onPaste={({ text }) => model.action({ type: 'paste', text })}
          onMouse={(mouse) => model.action(mouseAction(mouse))}
          onResize={model.resize}
          onFocus={() => {
            focused.set(true);
            model.takeControl();
          }}
          onBlur={() => {
            focused.set(false);
            model.release();
          }}
          style={{ flex: 1, minHeight: 0 }}
        />
      </If>
      <If when={!model.running()}>
        <Text style={{ ...captionTextStyle, flexShrink: 0, color: C.muted }}>
          {terminalStatus(result().status)}
          {result().exitCode != null ? ' · ' + tr('Exit {code}', { code: result().exitCode! }) : ''}
        </Text>
      </If>
      <If when={Boolean(message())}>
        <InlineCallout
          message={message()}
          tone={model.error() ? 'danger' : 'info'}
          action={
            model.error()
              ? { label: tr('Reconnect'), onPress: inputAction(model.retry, null) }
              : undefined
          }
        />
      </If>
      <If when={confirmation() && model.canStop()}>
        <ModalDialog size="alert" onCancel={() => confirmation.set(false)}>
          <DialogHeader
            title={tr('Stop this agent command?')}
            detail={
              result().cmd + '\n' + tr('The agent sees it as stopped and may start it again.')
            }
          />
          <DialogFooter>
            <SettingsButton
              label={tr('Cancel')}
              tone="quiet"
              autoFocus
              onPress={() => confirmation.set(false)}
            />
            <SettingsButton
              label={tr('Stop process')}
              accessibilityLabel={tr('Confirm stop terminal process')}
              tone="danger"
              onPress={() => {
                confirmation.set(false);
                void model.stop();
              }}
            />
          </DialogFooter>
        </ModalDialog>
      </If>
    </View>
  );
}
