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
  host,
  keymap,
  nativeComponent,
  type NativeComponentRef,
  platform,
  signal,
  Text,
  View,
  type JSX,
  type Signal,
} from 'nsh';
import { Input } from 'nsh/base';
import { Icon } from '../../../products/maka/workbench/app/Icon';
import {
  Button,
  contrast,
  FONT_SIZES,
  FONT_WEIGHTS,
  layeredColor,
  lookRadius,
  PILL,
  Tooltip,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';
import { currentWindow, displays, Menu, Window, type WindowRef } from 'nsh/desktop';
import type { UiEmbeddedViewProps, UiModule } from '../../../packages/plugin-sdk/src/workbench.js';
import {
  quickToolView,
  type QuickToolInput,
} from '../../../packages/plugin-sdk/src/workbench-views.js';
import { localizedKeywords, tr } from '../../../products/maka/workbench/app/locale';
import {
  COLORS,
  createSettings,
  ScreenshotSettingsPage,
  SIZES,
  type InkSize,
  type Preferences,
  type ScreenshotSettings,
} from './settings';

const terms = () =>
  localizedKeywords(
    ['screenshot', 'capture', 'snip', 'jietu', 'jt'],
    'launcher.keywords.screenshot',
  );

type Failure = {
  message: string;
  permission: boolean;
  restart?: boolean;
  application?: string | null;
};
type Rect = { x: number; y: number; width: number; height: number };
type Size = { width: number; height: number };

const Stage = nativeComponent<
  {
    folder: string | null;
    pictureBoxes: boolean;
    viewport?: { id: string; bounds: Rect; scale: number; pictureBoxes: boolean } | null;
  },
  {
    ready: { elements: boolean };
    selection: Rect | null;
    pin: Rect;
    done: null;
    cancel: null;
    saveCancelled: null;
    failed: Failure;
    text: { x: number; y: number };
  }
>('maka.screenshot', {
  props: ['folder', 'pictureBoxes', 'viewport'],
  events: ['ready', 'selection', 'pin', 'done', 'cancel', 'saveCancelled', 'failed', 'text'],
});

const TOOLS = [
  ['rectangle', 'Rectangle'],
  ['ellipse', 'Ellipse'],
  ['arrow', 'Arrow'],
  ['pen', 'Pen'],
  ['marker', 'Highlighter'],
  ['text', 'Text'],
  ['mosaic', 'Mosaic'],
  ['number', 'Numbered marker'],
] as const;
type Tool = (typeof TOOLS)[number][0];

const TOOL_BUTTON = 30;
const SIZE_BUTTON = 24;
const PLATE_PADDING = 4;
const GAP = 8;
const EDGE = 8;
const barHeight = () => TOOL_BUTTON + PLATE_PADDING * 2 + useResolvedTheme().geometry.lineWidth * 2;
const inkBarHeight = () =>
  SIZE_BUTTON + PLATE_PADDING * 2 + useResolvedTheme().geometry.lineWidth * 2;
const quietFocus = () => {
  const theme = useResolvedTheme();
  return theme.terminal
    ? { backgroundColor: theme.colors.raised }
    : {
        outlineStyle: 'solid' as const,
        outlineWidth: 2,
        outlineColor: theme.states.focusRing,
        outlineOffset: -2,
      };
};
const actionFocus = () => {
  const theme = useResolvedTheme();
  return theme.terminal
    ? { backgroundColor: theme.colors.actionHover }
    : {
        outlineStyle: 'solid' as const,
        outlineWidth: 2,
        outlineColor: theme.states.focusRing,
        outlineOffset: 2,
      };
};
const swatchFocus = () => {
  const theme = useResolvedTheme();
  return theme.terminal
    ? { borderColor: theme.colors.accent }
    : {
        outlineStyle: 'solid' as const,
        outlineWidth: 2,
        outlineColor: theme.states.focusRing,
        outlineOffset: 2,
      };
};
const plate = () => {
  const theme = useResolvedTheme();
  return {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 2,
    padding: PLATE_PADDING,
    borderRadius: theme.terminal ? 0 : lookRadius(theme.look, 12),
    borderWidth: theme.geometry.lineWidth,
    borderColor: theme.colors.lineSoft,
    backgroundColor: theme.surfaces.floating.background,
    ...(theme.terminal || !theme.surfaces.floating.boxShadow
      ? {}
      : { boxShadow: theme.surfaces.floating.boxShadow ?? undefined }),
  } as const;
};
const hint = () => ({
  fontSize: FONT_SIZES.small,
  lineHeight: 16,
  color: useResolvedTheme().surfaces.floating.foregrounds.muted,
});

function CardButton(props: { label: string; primary?: boolean; onPress(): void }) {
  const theme = () => useResolvedTheme();
  const raisedFill = () => theme().surfaces.inline.background;
  return (
    <Button
      emphasis={props.primary ? 'primary' : 'default'}
      surface="panel"
      accessibilityLabel={props.label}
      onPress={props.onPress}
      style={{
        minHeight: 28,
        height: 28,
        paddingHorizontal: 12,
        paddingVertical: 0,
        borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
        justifyContent: 'center',
        backgroundColor: props.primary ? theme().colors.action : raisedFill(),
      }}
      hoverStyle={
        props.primary
          ? undefined
          : {
              backgroundColor: theme().terminal
                ? theme().colors.raised
                : layeredColor(
                    raisedFill(),
                    theme().colors.text,
                    'hover',
                    theme().dark,
                    theme().highContrast,
                  ),
            }
      }
      activeStyle={
        props.primary
          ? undefined
          : {
              backgroundColor: theme().terminal
                ? theme().colors.pressed
                : layeredColor(
                    raisedFill(),
                    theme().colors.text,
                    'press',
                    theme().dark,
                    theme().highContrast,
                  ),
            }
      }
      focusStyle={props.primary ? actionFocus() : quietFocus()}
    >
      <Text
        style={{
          fontSize: FONT_SIZES.secondary,
          lineHeight: 18,
          fontWeight: FONT_WEIGHTS.medium,
          color: props.primary ? theme().colors.onAction : theme().surfaces.inline.foregrounds.text,
        }}
      >
        {props.label}
      </Text>
    </Button>
  );
}

function ToolButton(props: {
  label: string;
  icon: Parameters<typeof Icon>[0]['name'];
  selected?: boolean;
  primary?: boolean;
  onPress(): void;
}) {
  const theme = () => useResolvedTheme();
  return (
    <Button
      emphasis={props.primary ? 'primary' : 'quiet'}
      surface="panel"
      accessibilityLabel={props.label}
      tooltip={<Tooltip content={props.label} />}
      selected={props.selected}
      onPress={props.onPress}
      style={{
        width: TOOL_BUTTON,
        minHeight: TOOL_BUTTON,
        height: TOOL_BUTTON,
        paddingHorizontal: 0,
        paddingVertical: 0,
        borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
        alignItems: 'center',
        justifyContent: 'center',
        backgroundColor: props.primary ? theme().colors.action : 'transparent',
      }}
      selectedStyle={props.primary ? undefined : { backgroundColor: theme().states.selected }}
      focusStyle={props.primary ? actionFocus() : quietFocus()}
    >
      <Icon
        name={props.icon}
        size={16}
        filled={props.selected}
        color={
          props.primary
            ? theme().colors.onAction
            : props.selected
              ? theme().surfaces.floating.foregrounds.text
              : theme().surfaces.floating.foregrounds.muted
        }
      />
    </Button>
  );
}

function Divider() {
  return (
    <View
      style={{
        width: 1,
        height: 16,
        marginHorizontal: 4,
        backgroundColor: useResolvedTheme().colors.lineSoft,
      }}
    />
  );
}

/** Below the selection, or above it when the screen ends, or inside it when neither fits. */
function place(selection: Rect, screen: Size, height: number) {
  const below = selection.y + selection.height + GAP;
  const above = selection.y - GAP - height;
  const top =
    below + height <= screen.height - EDGE
      ? below
      : above >= EDGE
        ? above
        : selection.y + selection.height - GAP - height;
  const right = Math.max(EDGE, screen.width - selection.x - selection.width);
  return { top, right };
}

type Ink = {
  tool: Signal<Tool | null>;
  color: Signal<string>;
  size: Signal<InkSize>;
};

function Toolbar(props: {
  command(name: string, args?: Record<string, unknown>): void;
  focusCanvas(): void;
  selection: Rect;
  screen: Size;
  ink: Ink;
}) {
  const { tool, color, size } = props.ink;
  const command = props.command;
  const inked = () => tool() !== null && tool() !== 'mosaic';
  const at = () =>
    place(props.selection, props.screen, barHeight() + (inked() ? GAP + inkBarHeight() : 0));
  return (
    <View
      onMouseUp={(event) => {
        if (event.button === 'left') props.focusCanvas();
      }}
      style={{
        position: 'absolute',
        top: at().top,
        right: at().right,
        alignItems: 'flex-end',
        gap: GAP,
      }}
    >
      <View style={plate()}>
        <Each of={TOOLS} key={(entry: (typeof TOOLS)[number]) => entry[0]}>
          {(entry) => {
            const [name, label] = entry();
            return (
              <ToolButton
                label={tr(label)}
                icon={name}
                selected={tool() === name}
                onPress={() => {
                  const next = tool() === name ? null : name;
                  tool.set(next);
                  command('tool', { tool: next });
                }}
              />
            );
          }}
        </Each>
        <Divider />
        <ToolButton label={tr('Undo')} icon="undo" onPress={() => command('undo')} />
        <ToolButton label={tr('Redo')} icon="redo" onPress={() => command('redo')} />
        <Divider />
        <ToolButton label={tr('Pin to screen')} icon="pin" onPress={() => command('pin')} />
        <ToolButton label={tr('Save')} icon="download" onPress={() => command('save')} />
        <ToolButton label={tr('Cancel')} icon="close" onPress={() => command('cancel')} />
        <ToolButton label={tr('Copy')} icon="check" primary onPress={() => command('copy')} />
      </View>
      <If when={inked()}>
        <View style={[plate(), { gap: 4, paddingHorizontal: 8 }]}>
          <Each of={SIZES} key={(entry: (typeof SIZES)[number]) => entry[0]}>
            {(entry) => {
              const [name, label, dot] = entry();
              return (
                <Button
                  emphasis="quiet"
                  surface="panel"
                  accessibilityLabel={tr(label)}
                  tooltip={<Tooltip content={tr(label)} />}
                  selected={size() === name}
                  onPress={() => {
                    size.set(name);
                    command('ink', { size: name });
                  }}
                  style={{
                    width: SIZE_BUTTON,
                    minHeight: SIZE_BUTTON,
                    height: SIZE_BUTTON,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    borderRadius: useResolvedTheme().terminal
                      ? 0
                      : lookRadius(useResolvedTheme().look, PILL),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                  selectedStyle={{ backgroundColor: useResolvedTheme().states.selected }}
                  focusStyle={quietFocus()}
                >
                  <View
                    style={{
                      width: dot,
                      height: dot,
                      borderRadius: dot / 2,
                      backgroundColor: color(),
                    }}
                  />
                </Button>
              );
            }}
          </Each>
          <Divider />
          <Each of={COLORS} key={(hex: string) => hex}>
            {(entry) => {
              const hex = entry();
              return (
                <Button
                  emphasis="bare"
                  surface="panel"
                  pressScale="icon"
                  accessibilityLabel={hex}
                  selected={color() === hex}
                  onPress={() => {
                    color.set(hex);
                    command('ink', { color: hex });
                  }}
                  style={{
                    width: 18,
                    minHeight: 18,
                    height: 18,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    borderRadius: useResolvedTheme().terminal
                      ? 0
                      : lookRadius(useResolvedTheme().look, PILL),
                    borderWidth: 2,
                    borderColor:
                      color() === hex
                        ? useResolvedTheme().surfaces.floating.foregrounds.text
                        : contrast(hex, useResolvedTheme().surfaces.floating.background) < 1.6
                          ? useResolvedTheme().surfaces.floating.foregrounds.secondary
                          : useResolvedTheme().colors.line,
                    backgroundColor: hex,
                  }}
                  hoverStyle={{
                    borderColor: useResolvedTheme().surfaces.floating.foregrounds.text,
                  }}
                  activeStyle={{
                    borderColor: useResolvedTheme().surfaces.floating.foregrounds.text,
                  }}
                  focusStyle={swatchFocus()}
                />
              );
            }}
          </Each>
        </View>
      </If>
    </View>
  );
}

function Pin(props: { size: Size; opacity: Signal<number>; command(name: 'copy' | 'save'): void }) {
  const window = currentWindow();
  const windows = platform.os === 'windows';
  const copy = () => props.command('copy');
  const save = () => props.command('save');
  const close = () => window.close();
  let scale = 1;
  const zoom = (next: number) => {
    scale = Math.max(0.1, Math.min(windows ? 4 : 8, next));
    window.setBounds({
      size: { width: props.size.width * scale, height: props.size.height * scale },
    });
  };
  const reset = () => zoom(1);
  keymap.bind({ escape: close, 'mod+c': copy, 'mod+s': save });
  if (windows) keymap.bind('ctrl+0', reset);
  else keymap.bind('cmd+w', close);
  let grab: { x: number; y: number };
  const drag = ({ pageX, pageY }: import('nsh').GestureResponderEvent) => {
    if (pageX === grab.x && pageY === grab.y) return;
    const origin = window.state()!.bounds.origin;
    window.setBounds({
      origin: { x: origin.x + pageX - grab.x, y: origin.y + pageY - grab.y },
    });
  };
  return (
    <View
      style={{
        position: 'absolute',
        top: 0,
        right: 0,
        bottom: 0,
        left: 0,
        borderWidth: windows ? 0 : useResolvedTheme().geometry.lineWidth,
        borderColor: '#80808080',
      }}
      onTouchStart={({ pageX, pageY }) => {
        grab = { x: pageX, y: pageY };
      }}
      onTouchMove={drag}
      onTouchEnd={drag}
      onPress={({ clickCount }) => {
        if (clickCount === 2) {
          if (windows) reset();
          else close();
        }
      }}
      onWheel={({ delta, modifiers }) => {
        if (!delta.y) return;
        if (windows && modifiers.control) {
          props.opacity.set(Math.max(48, Math.min(255, props.opacity() - Math.sign(delta.y) * 16)));
        } else zoom(delta.y < 0 ? scale * 1.1 : scale / 1.1);
      }}
      onContextMenu={
        windows
          ? (event) => {
              void Menu.popup(
                [
                  { label: tr('Copy'), shortcut: 'ctrl+c', onSelect: copy },
                  { label: tr('Save'), shortcut: 'ctrl+s', onSelect: save },
                  { label: '100%', shortcut: 'ctrl+0', onSelect: reset },
                  { label: tr('Close'), shortcut: 'escape', onSelect: close },
                ],
                event.pagePosition,
              );
            }
          : undefined
      }
    />
  );
}

function Overlay(props: {
  screen: Size;
  preferences: Preferences;
  freeze?: string;
  initialFailure?: Failure;
  scale: number;
  finish(keep?: WindowRef): void;
  openSystemPermissions(): void;
  setVisible(visible: boolean): void;
}) {
  let stage: NativeComponentRef | undefined;
  let canvas: import('nsh').ViewRef | undefined;
  // The stage takes the keys without activating Maka, which would bring its main window forward.
  const window = currentWindow();
  window.focus();
  const failure = signal<Failure | null>(props.initialFailure ?? null);
  const selection = signal<Rect | null>(null);
  const elements = signal(true);
  const pinned = signal<Size | null>(null);
  const opacity = signal(255);
  const textAt = signal<{ x: number; y: number } | null>(null);
  let draft = '';
  const settleText = (value?: string) => {
    if (textAt() === null) return;
    textAt.set(null);
    draft = '';
    if (value?.trim()) stage?.command('text', { value });
    else if (platform.os === 'windows') stage?.command('discardText');
  };
  const openPermissions = () => {
    props.finish();
    props.openSystemPermissions();
  };
  let saving = false;
  const resume = () => {
    if (!saving) return;
    saving = false;
    if (!pinned() && !props.preferences.folder) {
      props.setVisible(true);
      window.focus();
      canvas?.focus();
    }
  };
  const command = (name: string, args: Record<string, unknown> = {}) => {
    if (platform.os === 'windows') {
      if (saving) return;
      settleText(draft);
      if (name === 'save') {
        saving = true;
        if (!pinned() && !props.preferences.folder) props.setVisible(false);
      }
    }
    if (pinned()) failure.set(null);
    stage?.command(name, args);
  };
  const viewport = () => {
    if (!props.freeze || pinned()) return null;
    const bounds = window.state()?.nativeContentBounds;
    return bounds
      ? {
          id: props.freeze,
          bounds,
          scale: props.scale,
          pictureBoxes: props.preferences.pictureBoxes,
        }
      : null;
  };
  // The stage keeps the tool while the toolbar hides during a drag, so the choice lives here too.
  const ink: Ink = {
    tool: signal<Tool | null>(null),
    color: signal(props.preferences.color),
    size: signal(props.preferences.size),
  };
  return (
    <View
      style={{ flex: 1 }}
      captureKeys={
        !pinned() && platform.os === 'windows' ? (failure() ? 'all' : ['escape']) : 'none'
      }
      onKeyDown={(event) => {
        if (pinned() || platform.os !== 'windows' || (!failure() && event.key !== 'Escape')) return;
        if (textAt() === null) props.finish();
        else {
          settleText();
          canvas?.focus();
        }
      }}
    >
      <Stage
        ref={(node) => (stage = node)}
        style={{
          position: 'absolute',
          top: 0,
          right: 0,
          bottom: 0,
          left: 0,
          opacity: opacity() / 255,
        }}
        folder={props.preferences.folder}
        pictureBoxes={props.preferences.pictureBoxes}
        viewport={viewport()}
        onReady={(ready) => {
          elements.set(ready.elements);
          stage?.command('ink', { color: ink.color(), size: ink.size() });
        }}
        onSelection={(rect) => selection.set(rect)}
        onPin={({ x, y, width, height }) => {
          const { origin } = window.state()!.contentBounds;
          const size = { width, height };
          props.finish(window);
          pinned.set(size);
          window.set({
            title: tr('Pin to screen'),
            level: 'floating',
            shadow: platform.os === 'macos',
          });
          window.setBounds({ origin: { x: origin.x + x, y: origin.y + y }, size });
          window.focus();
        }}
        onDone={() => {
          if (pinned()) resume();
          else props.finish();
        }}
        onCancel={() => props.finish()}
        onSaveCancelled={resume}
        onFailed={(failed) => {
          resume();
          failure.set(failed);
        }}
        onText={(point) => textAt.set(point)}
      />
      <If when={pinned() !== null}>
        <Pin size={pinned()!} opacity={opacity} command={command} />
      </If>
      <If when={!pinned() && platform.os === 'windows'}>
        <View
          style={{ position: 'absolute', top: 0, right: 0, bottom: 0, left: 0 }}
          focusable
          ref={(node) => {
            canvas = node;
            node?.focus();
          }}
          captureKeys={failure() ? 'all' : ['enter']}
          onKeyDown={(event) => {
            if (!failure() && event.key === 'Enter') command('copy');
          }}
          onStartShouldSetResponder={() => true}
          onResponderGrant={(event) => {
            settleText(draft);
            stage?.command('begin', { x: event.pageX, y: event.pageY });
          }}
          onResponderMove={(event) => stage?.command('move', { x: event.pageX, y: event.pageY })}
          onResponderRelease={(event) => stage?.command('end', { x: event.pageX, y: event.pageY })}
          onResponderTerminate={() => stage?.command('interrupt')}
          onMouseMove={(event) => {
            if (event.pressedButton === null && !selection())
              stage?.command('hover', event.pagePosition);
          }}
        />
      </If>
      <If when={textAt() !== null}>
        <Input
          autoFocus
          multiline
          submitBehavior="submit"
          onChange={({ value }) => {
            draft = value;
          }}
          onKeyPress={({ key }) => {
            if (platform.os === 'windows' && key === 'Escape') {
              settleText();
              canvas?.focus();
            }
          }}
          onSubmit={({ text }) => {
            settleText(text);
            canvas?.focus();
          }}
          style={{
            position: 'absolute',
            left: Math.max(EDGE, Math.min(textAt()!.x, props.screen.width - 220 - EDGE)),
            top: Math.max(EDGE, Math.min(textAt()!.y, props.screen.height - 60 - EDGE)),
            fontSize: useUiShared().isTouchIdiom() ? 16 : FONT_SIZES.body,
            lineHeight: useResolvedTheme().terminal ? 16 : useUiShared().isTouchIdiom() ? 22 : 20,
            width: 220,
            height: 60,
            padding: 8,
            borderRadius: useResolvedTheme().terminal ? 0 : lookRadius(useResolvedTheme().look, 8),
            borderWidth: useResolvedTheme().geometry.lineWidth,
            borderColor: useResolvedTheme().colors.line,
            backgroundColor: useResolvedTheme().surfaces.floating.background,
            color: useResolvedTheme().surfaces.floating.foregrounds.text,
            ...(useResolvedTheme().terminal || !useResolvedTheme().surfaces.floating.boxShadow
              ? {}
              : { boxShadow: useResolvedTheme().surfaces.floating.boxShadow ?? undefined }),
          }}
          focusStyle={{ borderColor: useResolvedTheme().colors.accent }}
        />
      </If>
      <If when={!pinned() && selection() !== null && failure() === null}>
        <Toolbar
          command={command}
          focusCanvas={() => canvas?.focus()}
          selection={selection()!}
          screen={props.screen}
          ink={ink}
        />
      </If>
      <If when={!pinned() && !elements() && selection() === null && failure() === null}>
        <View
          style={[
            { position: 'absolute', top: 12, left: 0, right: 0, alignItems: 'center' },
            { pointerEvents: 'box-none' },
          ]}
        >
          <View style={[plate(), { gap: 8, paddingVertical: 4, paddingHorizontal: 12 }]}>
            <Text style={hint()}>
              {tr('Allow Accessibility to snap to the controls inside windows.')}
            </Text>
            <CardButton label={tr('System permissions')} onPress={openPermissions} />
          </View>
        </View>
      </If>
      <If when={failure() !== null}>
        <View
          style={[
            { position: 'absolute', top: 0, right: 0, bottom: 0, left: 0 },
            { alignItems: 'center', justifyContent: 'center', pointerEvents: 'box-none' },
          ]}
        >
          <View
            style={{
              maxWidth: 420,
              gap: 8,
              padding: 16,
              borderRadius: useResolvedTheme().terminal
                ? 0
                : lookRadius(useResolvedTheme().look, 24),
              borderWidth: useResolvedTheme().geometry.lineWidth,
              borderColor: useResolvedTheme().colors.lineSoft,
              backgroundColor: useResolvedTheme().surfaces.modal.background,
              ...(useResolvedTheme().terminal || !useResolvedTheme().surfaces.modal.boxShadow
                ? {}
                : { boxShadow: useResolvedTheme().surfaces.modal.boxShadow ?? undefined }),
            }}
          >
            <Text
              style={{
                fontSize: FONT_SIZES.body,
                lineHeight: 20,
                color: useResolvedTheme().surfaces.modal.foregrounds.text,
              }}
            >
              {failure()!.restart
                ? tr('permissionGuide.restartHint', {
                    application: failure()!.application || 'Maka',
                  })
                : failure()!.permission
                  ? tr('permissionSetup.enable', {
                      permission: tr('Screen & System Audio Recording'),
                    })
                  : tr('The screenshot failed: {reason}', { reason: failure()!.message })}
            </Text>
            <If when={failure()!.permission}>
              <View style={{ gap: 8 }}>
                <Text style={hint()}>
                  {tr('Desktop features') + ' → ' + tr('Screen & System Audio Recording')}
                </Text>
                <CardButton label={tr('System permissions')} primary onPress={openPermissions} />
              </View>
            </If>
            <If when={pinned() !== null}>
              <CardButton label={tr('Close')} onPress={() => failure.set(null)} />
            </If>
            <If when={!pinned()}>
              <Text style={hint()}>{tr('Press any key to close')}</Text>
            </If>
          </View>
        </View>
      </If>
    </View>
  );
}

let captureId = 0;
let capturing = false;

function capture(
  preferences: Preferences,
  openSystemPermissions: () => void,
  freeze?: string,
  initialFailure?: Failure,
) {
  const id = ++captureId;
  const windows: WindowRef[] = [];
  let finished = false;
  const finish = (keep?: WindowRef) => {
    if (finished) return;
    finished = true;
    for (const window of windows.splice(0)) if (window !== keep) window.close();
    if (freeze) void host.call('screenshot.release', { id: freeze });
    capturing = false;
  };
  try {
    for (const display of displays()) {
      const window = Window.open(
        () => (
          <Overlay
            screen={display.bounds.size}
            preferences={preferences}
            freeze={freeze}
            initialFailure={initialFailure}
            scale={display.scaleFactor}
            finish={finish}
            openSystemPermissions={openSystemPermissions}
            setVisible={(visible) => {
              for (const window of windows) {
                if (visible) window.show();
                else window.hide();
              }
            }}
          />
        ),
        {
          id: `maka.screenshot.${id}.${display.id}`,
          kind: 'popup',
          title: tr('Capture a screen region'),
          display: display.id,
          defaultPosition: { x: display.bounds.origin.x, y: display.bounds.origin.y },
          defaultSize: { width: display.bounds.size.width, height: display.bounds.size.height },
          activate: false,
          level: 'aboveDock',
          transparent: true,
          shadow: false,
          closeOnBlur: false,
          closeOnEscape: false,
        },
      );
      windows.push(window);
      window.on('close', finish);
    }
    if (!windows.length) finish();
  } catch (error) {
    finish();
    throw error;
  }
}

function Screenshot(props: { input: QuickToolInput; settings: ScreenshotSettings }) {
  const { input, settings } = props;
  input.attach({
    items: () => [],
    entries: () => [
      {
        id: 'capture',
        title: tr('Capture a screen region'),
        icon: 'camera',
        keywords: [tr('screenshot keyword'), ...terms()],
        run: async () => {
          // The launcher floats above everything, so it has to be gone before the screen freezes.
          input.close();
          if (capturing) return;
          capturing = true;
          const preferences = settings.current();
          if (platform.os !== 'windows') {
            capture(preferences, input.openSystemPermissions);
            return;
          }
          let id: unknown;
          try {
            id = await host.call('screenshot.capture', {});
            if (typeof id !== 'string') throw new Error('Missing screenshot identifier');
          } catch (error) {
            capture(preferences, input.openSystemPermissions, undefined, {
              message: String(error),
              permission: false,
            });
            return;
          }
          capture(preferences, input.openSystemPermissions, id);
        },
      },
    ],
  });
  return null;
}

export const activate: UiModule<JSX.Element>['activate'] = () => {
  const settings = createSettings();
  return {
    exports: {
      tool: {
        kind: 'view',
        contract: quickToolView.id,
        render: ({ input }: UiEmbeddedViewProps<QuickToolInput, JSX.Element>) =>
          platform.os === 'macos' || platform.os === 'windows' ? (
            <Screenshot input={input} settings={settings} />
          ) : null,
      },
      preferences: {
        kind: 'settings',
        render: () => <ScreenshotSettingsPage settings={settings} />,
      },
    },
  };
};
