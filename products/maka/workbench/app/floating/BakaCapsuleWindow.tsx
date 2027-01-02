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
  batch,
  cleanup,
  computed,
  effect,
  platform,
  reduceMotion,
  signal,
  Storage,
  untracked,
  View,
  type JSX,
  type Signal,
} from 'nsh';
import type { FloatingSessionInput } from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import { createRelayInput, type Editor } from './voiceRelay';
import { displays, GlobalShortcut, Menu, Window, type MenuItem } from 'nsh/desktop';
import { isCallTextActive, realtime } from '../bakaRealtime';
import { subscribeStreamFrame } from '../streamPacing';
import { tr } from '../locale';
import { useResolvedTheme } from '@maka-agent/ui';
import { desktopGlass, DesktopCapsule } from '../BakaCapsule';
import type { BakaWorkbench } from '../bakaWorkbench';
import { holdDictation, DictationContent } from '../holdDictation';
import { dictationPreferences, supportsDictation } from '../dictationPreferences';
import { useHost } from '../host';
import { FLOATING_CAPSULE_HIDE_SYMBOL } from '../trayMenuCore';
import type { TrayFloatingCapsuleControl } from '../trayMenuPreferences';
import { BakaFloatingPanel } from './BakaFloatingPanel';
import { RelayBar } from './RelayBar';
import {
  applyDesktopOverlayState,
  capsuleWindowId,
  clearPlacementCooldown,
  desktopMover,
  floatingTargetKey,
  glassFrame,
  glassInset,
  glassRadius,
  headerHeight,
  interpolateFrame,
  noticeForDictationTransition,
  pinAt,
  parsePin,
  resolveFloatingCapsuleVisibility,
  settleDesktopOverlayExpansion,
  solveOverlay,
  type Layout,
  type Pin,
  type Shown,
} from './FloatingOverlayController';
import { watchFloating } from './watchFloating';
import { cursorPosition, windowBounds, type DesktopRect } from './windowBounds';

const key = 'maka.baka.desktop.pin';

export function BakaCapsuleWindow(props: {
  work: BakaWorkbench;
  visible(value: boolean): void;
  tray?(control: TrayFloatingCapsuleControl | null): void;
  conversation(input: FloatingSessionInput): JSX.Element;
}) {
  const host = useHost();
  const request = signal<Shown | null>(null);
  const expanded = signal(false);
  const notice = signal<Shown | null>(null);
  const editor = signal<Editor | null>(null);
  const temporarilyHidden = signal(false);

  const pin = signal<Pin | null | undefined>(undefined, { equals: false });
  const layout = signal<Layout | undefined>(undefined);
  const dictating = computed(() => holdDictation.active());
  if (supportsDictation())
    void dictationPreferences
      .initialize()
      .catch((reason) => console.warn('Dictation settings', reason));
  const restored = Storage.getItem(key)
    .then((raw) => pin.set(parsePin(raw)))
    .catch((reason) => {
      console.warn('Desktop capsule position', reason);
      pin.set(null);
    });
  const setPin = (next: Pin | null) => {
    if (next === null) layout.update(clearPlacementCooldown);
    pin.set(next);
    const write = next ? Storage.setItem(key, JSON.stringify(next)) : Storage.removeItem(key);
    void write.catch((reason) => console.warn('Desktop capsule position', reason));
  };
  const move = desktopMover(
    () => ({
      screens: displays(),
      dictating: dictating(),
      realtime: voice(),
      canHide: visibility().canHide,
    }),
    cursorPosition,
    windowBounds,
    (next) =>
      batch(() => {
        temporarilyHidden.set(next.temporarilyHidden);
        setPin(next.pin);
      }),
  );
  watchFloating(
    host.subscribe('agent', 'watchDesktopOverlay', {}),
    async (state) => {
      if (state.kind === 'moved') {
        await restored;
        await move(state).catch((reason) => console.warn('Moving desktop capsule', reason));
        return;
      }
      batch(() => {
        if (state.kind === 'shown') temporarilyHidden.set(false);
        const next = applyDesktopOverlayState(
          {
            request: untracked(request),
            expanded: untracked(expanded),
            notice: untracked(notice),
          },
          state,
          untracked(editor),
        );
        request.set(next.request);
        expanded.set(next.expanded);
        notice.set(next.notice);
      });
    },
    () => request.set(null),
  );
  const voice = computed<'call' | 'ready' | undefined>(() =>
    realtime.session() === 'call' ? 'call' : realtime.preferences().enabled ? 'ready' : undefined,
  );
  const visibility = computed(() =>
    resolveFloatingCapsuleVisibility(
      {
        hasRequest: request() !== null || notice() !== null,
        dictating: dictating(),
        voice: voice(),
      },
      temporarilyHidden(),
    ),
  );
  effect(() => {
    if (visibility().shouldClearHidden) temporarilyHidden.set(false);
  });
  const hide = () => {
    if (untracked(visibility).canHide) temporarilyHidden.set(true);
  };
  const toggleHidden = () => {
    const current = untracked(visibility);
    if (!current.canHide) return;
    temporarilyHidden.set(!current.temporarilyHidden);
  };
  effect(() => {
    const current = visibility();
    props.tray?.(
      current.canHide ? { hidden: current.temporarilyHidden, toggle: toggleHidden } : null,
    );
  });
  cleanup(() => props.tray?.(null));
  const visible = computed(() => visibility().visible);
  let wasDictating = false;
  effect(() => {
    const recording = dictating();
    const current = untracked(notice);
    const next = noticeForDictationTransition(current, wasDictating, recording);
    wasDictating = recording;
    if (next !== current) {
      batch(() => {
        if (next === null && current !== null && current !== untracked(request)) {
          request.set(current);
        }
        notice.set(next);
      });
    }
  });
  effect(() => {
    const screens = displays();
    const lock = pin();
    const canHide = visibility().canHide;
    if (!visible() || lock === undefined || !screens.length) {
      layout.set(undefined);
      return;
    }
    const locked = lock && screens.some((screen) => screen.id === lock.display);
    const placement = (request() ?? notice())?.placement;
    const recording = dictating();
    const mode = voice();
    let stale = false;
    cleanup(() => {
      stale = true;
    });
    const update = async () => {
      const windows = locked ? [] : await windowBounds();
      if (stale) return;
      const next = solveOverlay({
        screens,
        windows: windows ?? [],
        placement,
        previous: untracked(layout),
        pin: lock,
        now: Date.now(),
        dictating: recording,
        realtime: mode,
        canHide,
      });
      layout.set(next);
    };
    void update().catch((reason) => console.warn('Desktop geometry', reason));
  });
  const shown = computed(() => visible() && layout() !== undefined);
  effect(() => props.visible(shown() && (request() !== null || notice() !== null)));
  cleanup(() => props.visible(false));
  return (
    <If when={shown()}>
      <CapsuleSurface
        work={props.work}
        rootId={host.rootId}
        layout={layout()!}
        request={request()}
        expanded={expanded()}
        notice={notice()}
        editor={editor}
        dictating={dictating()}
        hide={visibility().canHide ? hide : undefined}
        conversation={props.conversation}
        toggle={() => {
          batch(() => {
            const next = settleDesktopOverlayExpansion(
              {
                request: untracked(request),
                expanded: untracked(expanded),
                notice: untracked(notice),
              },
              !untracked(expanded),
            );
            request.set(next.request);
            expanded.set(next.expanded);
            notice.set(next.notice);
          });
        }}
        collapse={() => {
          batch(() => {
            const next = settleDesktopOverlayExpansion(
              {
                request: untracked(request),
                expanded: untracked(expanded),
                notice: untracked(notice),
              },
              false,
            );
            request.set(next.request);
            expanded.set(next.expanded);
            notice.set(next.notice);
          });
        }}
        pin={(point) => setPin(pinAt(point, displays()))}
        autoPosition={pin() ? () => setPin(null) : undefined}
      />
    </If>
  );
}

function CapsuleSurface(props: {
  work: BakaWorkbench;
  rootId: string;
  layout: Layout;
  request: Shown | null;
  expanded: boolean;
  dictating: boolean;
  notice: object | null;
  editor: Signal<Editor | null>;
  hide?: (() => void) | undefined;
  conversation(input: FloatingSessionInput): JSX.Element;
  toggle(): void;
  collapse(): void;
  pin(point: { x: number; y: number }): void;
  autoPosition: (() => void) | undefined;
}) {
  const editor = props.editor;
  const focused = computed(() => editor() !== null);
  const { edit, editNote, release } = createRelayInput(editor, editor.set);
  const releaseEditor = (note?: string | null) => {
    release(note);
    if (!props.request && props.expanded) props.collapse();
  };
  cleanup(() => {
    untracked(() => release(null));
  });
  effect(() => {
    const activeKey = props.request ? floatingTargetKey(props.request.target) : null;
    const current = untracked(editor);
    if (
      current?.kind === 'note' &&
      current.targetKey !== undefined &&
      current.targetKey !== activeKey
    ) {
      untracked(() => release(null));
    }
  });
  const callTyping = computed(() => isCallTextActive(realtime.session(), realtime.state()));
  const canType = computed(() => (!!props.request || callTyping()) && !props.dictating);
  const shortcut = () => {
    if (!props.expanded) props.toggle();
    edit(callTyping() ? 'call' : 'quick');
  };
  const toggleCallType = () => {
    if (editor()?.kind === 'call') {
      releaseEditor();
      return;
    }
    if (!callTyping()) return;
    if (!props.expanded) props.toggle();
    edit('call');
  };
  effect(() => {
    if (editor()?.kind === 'call' && !callTyping()) untracked(releaseEditor);
  });
  const typing = computed(() => realtime.preferences().typing);
  effect(() => {
    cleanup(realtime.bindTypingShortcut(GlobalShortcut, canType() ? typing() : null, shortcut));
  });
  const frame = signal<DesktopRect>(props.layout.capsule);
  const content = signal(0);
  const engaged = signal(false);
  let timer: ReturnType<typeof setTimeout> | undefined;
  const engage = () => {
    clearTimeout(timer);
    engaged.set(true);
  };
  const leave = () => {
    clearTimeout(timer);
    engaged.set(false);
  };
  cleanup(() => clearTimeout(timer));
  effect(() => {
    props.request;
    props.expanded;
    props.dictating;
    leave();
  });
  const open = () => props.expanded && canType();
  effect(() => {
    if (!open()) untracked(releaseEditor);
  });
  const target = computed(() => glassFrame(props.layout, open() ? content() : 0));
  let moving = false;
  let dragged = false;
  effect(() => {
    const to = target();
    const from = untracked(frame);
    const win = Window.get(capsuleWindowId);
    const snap = dragged || props.dictating || reduceMotion();
    dragged = false;
    if (
      !win ||
      (from.x === to.x && from.y === to.y && from.width === to.width && from.height === to.height)
    )
      return;
    const place = (rect: DesktopRect) => {
      frame.set(rect);
      win.setBounds({
        origin: { x: rect.x, y: rect.y },
        size: { width: rect.width, height: rect.height },
      });
    };
    if (snap) {
      place(to);
      return;
    }
    moving = true;
    const duration = to.width < from.width ? 232 : 308;
    let start: number | undefined;
    const stop = subscribeStreamFrame((now) => {
      start ??= now;
      const t = Math.min(1, (now - start) / duration);
      place(interpolateFrame(from, to, t));
      moving = t < 1;
      return moving;
    });
    cleanup(() => {
      stop();
      moving = false;
    });
  });
  effect(() => {
    if (!focused()) return;
    const win = Window.get(capsuleWindowId)!;
    const frame = requestAnimationFrame(() => win.focus());
    cleanup(() => {
      cancelAnimationFrame(frame);
      // A nonactivating NSPanel keeps the keyboard until ordered out even after canBecomeKeyWindow changes.
      if (win.state()?.focused) {
        win.hide();
        win.show();
      }
    });
  });
  const progress = () => {
    const { capsule, panel } = props.layout;
    if (panel.width !== capsule.width) {
      return Math.max(
        0,
        Math.min(1, (frame().width - capsule.width) / (panel.width - capsule.width)),
      );
    }
    const extra = Math.min(panel.height, Math.ceil(content()));
    if (extra > 0) {
      return Math.max(0, Math.min(1, (frame().height - capsule.height) / extra));
    }
    return open() ? 1 : 0;
  };
  const openBaka = () => {
    Window.get('main')?.focus();
    void props.work.openBakaOn(props.rootId);
  };
  return (
    <Window
      id={capsuleWindowId}
      kind="panel"
      frame="none"
      level="aboveDock"
      workspaces="all"
      activate={false}
      focusable={focused()}
      onFocusChange={({ focused }) => {
        if (!focused) releaseEditor();
      }}
      transparent
      shadow={false}
      closeOnEscape={false}
      capture={false}
      pointerEvents="box-none"
      resizable={false}
      defaultPosition={{ x: frame().x, y: frame().y }}
      defaultSize={{ width: frame().width, height: frame().height }}
      onBoundsChange={({ bounds: { origin, size } }) => {
        const current = frame();
        if (
          moving ||
          props.dictating ||
          Math.abs(size.width - current.width) > 1 ||
          Math.abs(size.height - current.height) > 1 ||
          (Math.abs(origin.x - current.x) <= 1 && Math.abs(origin.y - current.y) <= 1)
        )
          return;
        dragged = true;
        frame.set({ ...current, ...origin });
        props.pin(origin);
      }}
    >
      <If
        when={props.dictating}
        else={
          <View
            macos={{
              backdrop: { material: 'hudWindow', blending: 'behindWindow', state: 'active' },
            }}
            windows={{ backdrop: { material: 'blur' } }}
            style={{
              ...desktopGlass(engaged()),
              width: frame().width,
              height: frame().height,
              borderRadius: headerHeight / 2 - (headerHeight / 2 - glassRadius) * progress(),
              pointerEvents: 'box-none',
            }}
          >
            <View
              style={{ pointerEvents: 'box-none' }}
              onMouseEnter={() => {
                clearTimeout(timer);
                timer = setTimeout(engage, 300);
              }}
              onMouseLeave={leave}
              onTouchStartCapture={engage}
            >
              <DesktopCapsule
                work={props.work}
                rootId={props.rootId}
                expanded={open()}
                progress={progress()}
                notice={props.notice}
                toggle={props.request || props.notice ? props.toggle : undefined}
                onType={toggleCallType}
                hide={props.hide}
                onContextMenu={() => {
                  const menuItems: MenuItem[] = [];
                  if (props.autoPosition) {
                    menuItems.push({
                      label: tr('Auto-position'),
                      ...(platform.os === 'macos'
                        ? { symbol: 'arrow.up.and.down.and.arrow.left.and.right' }
                        : {}),
                      onSelect: props.autoPosition,
                    });
                  }
                  if (props.hide) {
                    menuItems.push(
                      {
                        label: tr('Hide floating Baka'),
                        ...(platform.os === 'macos'
                          ? { symbol: FLOATING_CAPSULE_HIDE_SYMBOL }
                          : {}),
                        onSelect: props.hide,
                      },
                      { type: 'separator' },
                    );
                  }
                  menuItems.push({
                    label: tr('Open Baka'),
                    ...(platform.os === 'macos' ? { symbol: 'macwindow' } : {}),
                    onSelect: openBaka,
                  });
                  void Menu.popup(menuItems);
                }}
                open={openBaka}
              />
              <If
                when={(props.request || callTyping()) && (open() || frame().height > headerHeight)}
              >
                <View
                  style={{
                    marginLeft: glassInset - useResolvedTheme().geometry.lineWidth,
                    opacity: Math.max(0, progress() * 2 - 1),
                    pointerEvents: 'box-none',
                  }}
                >
                  <If
                    when={props.request}
                    else={
                      <View
                        style={{
                          width: props.layout.panel.width - 2 * glassInset,
                          paddingBottom: glassInset,
                        }}
                        onLayout={({ bounds }) => content.set(bounds.size.height)}
                      >
                        <RelayBar
                          sessionId={null}
                          compact
                          open={open}
                          editor={editor()}
                          edit={edit}
                          release={releaseEditor}
                        />
                      </View>
                    }
                  >
                    <Each of={[props.request!.target.sessionId]} key={(sessionId) => sessionId}>
                      {(sessionId) => (
                        <BakaFloatingPanel
                          sessionId={sessionId()}
                          target={() => props.request?.target ?? null}
                          open={open}
                          engage={engage}
                          editNote={editNote}
                          editor={editor()}
                          edit={edit}
                          release={releaseEditor}
                          layout={props.layout}
                          conversation={props.conversation}
                          engaged={engaged()}
                          measure={content.set}
                        />
                      )}
                    </Each>
                  </If>
                </View>
              </If>
            </View>
          </View>
        }
      >
        <View style={{ width: props.layout.capsule.width, pointerEvents: 'none' }}>
          <DictationContent />
        </View>
      </If>
    </Window>
  );
}
