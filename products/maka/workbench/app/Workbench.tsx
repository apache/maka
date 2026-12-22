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
  cleanup,
  context,
  effect,
  inputAction,
  keyboardFrame,
  keymap,
  safeArea,
  signal,
  split,
  View,
  platform,
  reduceMotion,
  windowSize,
  type JSX,
  type ViewRef,
} from 'nsh';
import {
  ContextMenu as BaseContextMenu,
  Input as BaseInput,
  Menu as BaseMenu,
  Popover as BasePopover,
  Presence,
  ResizablePanel,
  ResizablePanelGroup,
} from 'nsh/base';
import { C, dropdownMotionProps, floatingElevation, lineWidth, motion, radius } from './ui';
import { tr } from './locale';
import { dialogTop, ownTitleBar, PANEL_INSET, TITLE_BAR_HEIGHT, topChromeBar } from './chrome';
import {
  BROWSER_MAX,
  BROWSER_MIN,
  canDockBrowserWidth,
  canDockPreviewWidth,
  CENTER_MIN,
  computeFloatingSideCardFrame,
  computeFloatingSideCardWidth,
  DEFAULT_SIDEBAR_WIDTH,
  MOBILE_BREAKPOINT,
  PREVIEW_MIN,
  SIDE_CARD_EDGE_INSET,
  SIDE_CARD_WIDTH,
  SIDE_CARD_Z_INDEX,
  sidePaneRoomWidth,
  WORKBENCH_CELL,
} from './sideCardLayout';
import { dialogMotionProps, hasOpenModalSurface, WindowDialog } from './ModalDialog';
import {
  createHoldRegistry,
  createSidebarHoverCore,
  supportsSidebarHoverPeek,
} from './sidebarHoverCore';

const CELL = WORKBENCH_CELL;
export { DEFAULT_SIDEBAR_WIDTH, MOBILE_BREAKPOINT, SIDE_CARD_WIDTH };
export const isCompactViewport = () => windowSize().width < MOBILE_BREAKPOINT;
const GAP = platform.idiom === 'terminal' ? CELL : 0;
const inset = () => (platform.idiom === 'terminal' || isCompactViewport() ? 0 : PANEL_INSET);
const available = () => windowSize().width - 2 * inset();
/** Clamped on narrow windows so the floating card fits comfortably inside the viewport. */
export const sideCardWidth = () =>
  Math.max(0, Math.min(SIDE_CARD_WIDTH, Math.floor(available() * 0.48)));

export const canDockBrowser = (withPreview = false) =>
  canDockBrowserWidth(available(), withPreview, GAP);
export const isBrowserDocked = (options: {
  expanded: boolean;
  previewShown?: boolean;
  previewFullscreen?: boolean;
}) => {
  const fullscreen = options.previewFullscreen ?? false;
  return options.expanded && canDockBrowser(Boolean(options.previewShown) && !fullscreen);
};
export const canDockPreview = () => canDockPreviewWidth(available(), GAP);
/** Side conversations that fit beside the selected one at the panels' minimum widths. */
export const sidePaneRoom = (browser: boolean, preview: boolean) =>
  sidePaneRoomWidth(available(), browser, preview);

export function sidePaneVisible(index: number, slots: number, preferred: number) {
  if (index < 0) return false;
  if (preferred < slots) return index < slots;
  return index === preferred || index < slots - 1;
}

export function createPreviewDialog(props: {
  shown(): boolean;
  suppressed(): boolean;
  focused(): boolean;
  close(): void;
}) {
  const open = signal(false);
  let wasDocked = canDockPreview();
  effect(() => {
    const docked = canDockPreview();
    if (!props.shown() || docked || props.suppressed()) open.set(false);
    else if (!wasDocked || props.focused()) open.set(true);
    else {
      props.close();
      open.set(false);
    }
    wasDocked = docked;
  });
  return open;
}

type SidebarHoverAcquireHold = (onCleanup: (release: () => void) => void) => void;
type SidebarHoverHoldContext = ReturnType<typeof context<SidebarHoverAcquireHold | null>>;
const SIDEBAR_HOVER_HOLD_CONTEXTS_KEY = Symbol.for('maka.workbench.sidebarHoverHoldContexts');
type GlobalWithSidebarHoverHoldContexts = typeof globalThis & {
  [SIDEBAR_HOVER_HOLD_CONTEXTS_KEY]?: WeakMap<typeof context, SidebarHoverHoldContext>;
};
// Plugin views can bundle their own copy of this module in the same NSH runtime, while separate
// app instances/HMR create distinct `context` functions; keying by `context` shares one provider
// across bundles without reusing a disposed instance's reactive graph.
const sidebarHoverHoldContext = (): SidebarHoverHoldContext => {
  const host = globalThis as GlobalWithSidebarHoverHoldContexts;
  const contexts = (host[SIDEBAR_HOVER_HOLD_CONTEXTS_KEY] ??= new WeakMap());
  let current = contexts.get(context);
  if (!current) {
    current = context<SidebarHoverAcquireHold | null>(null);
    contexts.set(context, current);
  }
  return current;
};

const sidebarHoverSupported = supportsSidebarHoverPeek(platform.idiom, ownTitleBar);

/** Keeps the floating sidebar open while `active`: e.g. a drag or native folder picker it started. */
export function holdSidebarHover(active: () => boolean) {
  if (!sidebarHoverSupported) return;
  const acquire = sidebarHoverHoldContext()();
  if (!acquire) return;
  effect(() => {
    if (!active()) return;
    acquire(cleanup);
  });
}

/** `Popover` that automatically holds a floating hover-peek sidebar open while open. */
export function Popover(props: Parameters<typeof BasePopover>[0]) {
  const motion = () => dropdownMotionProps(props.placement ?? 'bottom', props.align ?? 'start');
  if (!sidebarHoverSupported || !sidebarHoverHoldContext()()) {
    return <BasePopover {...motion()} {...props} />;
  }
  const [own, rest] = split(props, ['onOpenChange']);
  const open = signal(Boolean(rest.defaultOpen));
  holdSidebarHover(() => rest.open ?? open());
  return (
    <BasePopover
      {...motion()}
      {...rest}
      onOpenChange={(event) => {
        open.set(event.open);
        own.onOpenChange?.(event);
      }}
    />
  );
}

/** `Menu` that automatically holds a floating hover-peek sidebar open while open. */
export function Menu(props: Parameters<typeof BaseMenu>[0]) {
  const motion = () => dropdownMotionProps(props.placement ?? 'bottom', props.align ?? 'start');
  if (!sidebarHoverSupported || !sidebarHoverHoldContext()()) {
    return <BaseMenu {...motion()} {...props} />;
  }
  const [own, rest] = split(props, ['onOpenChange']);
  const open = signal(Boolean(rest.defaultOpen));
  holdSidebarHover(() => rest.open ?? open());
  return (
    <BaseMenu
      {...motion()}
      {...rest}
      onOpenChange={(event) => {
        open.set(event.open);
        own.onOpenChange?.(event);
      }}
    />
  );
}

/** `ContextMenu` that automatically holds a floating hover-peek sidebar open while open. */
export function ContextMenu(props: Parameters<typeof BaseContextMenu>[0]) {
  const motion = () => dropdownMotionProps('bottom', 'start');
  if (!sidebarHoverSupported || !sidebarHoverHoldContext()()) {
    return <BaseContextMenu {...motion()} {...props} />;
  }
  const [own, rest] = split(props, ['onOpenChange']);
  const open = signal(false);
  holdSidebarHover(() => rest.open ?? open());
  return (
    <BaseContextMenu
      {...motion()}
      {...rest}
      onOpenChange={(event) => {
        open.set(event.open);
        own.onOpenChange?.(event);
      }}
    />
  );
}

/** `Input` that automatically holds a floating hover-peek sidebar open while focused. */
export function Input(props: Parameters<typeof BaseInput>[0]) {
  if (!sidebarHoverSupported || !sidebarHoverHoldContext()()) return <BaseInput {...props} />;
  const [own, rest] = split(props, ['onFocus', 'onBlur']);
  const focused = signal(Boolean(rest.autoFocus));
  holdSidebarHover(focused);
  return (
    <BaseInput
      {...rest}
      onFocus={() => {
        focused.set(true);
        own.onFocus?.();
      }}
      onBlur={() => {
        focused.set(false);
        own.onBlur?.();
      }}
    />
  );
}

export type SidebarHover = {
  shown(): boolean;
  waitingForExit(): boolean;
  hover(entered: boolean, unmounted?: boolean): void;
  hoverOverlay(entered: boolean): void;
  notePointerOutside(): void;
  acquireHold: SidebarHoverAcquireHold;
  close(): void;
};

/** The collapsed sidebar's hover-peek on native desktops; `null` on Web, touch idioms and terminals. */
export function createSidebarHover(available: () => boolean): SidebarHover | null {
  const shown = signal(false);
  const waitingForExit = signal(false);
  const core = createSidebarHoverCore(
    { idiom: platform.idiom, ownTitleBar },
    shown.set,
    waitingForExit.set,
  );
  if (!core) return null;
  const holdCount = signal(0);
  const holds = createHoldRegistry(holdCount.set);
  effect(() => core.setAvailable(available() && !isCompactViewport()));
  effect(() => core.setHeld(holdCount() > 0 || hasOpenModalSurface()));
  cleanup(() => {
    holds.clear();
    core.dispose();
  });
  return {
    shown,
    waitingForExit,
    hover: core.hover,
    hoverOverlay: core.hoverOverlay,
    notePointerOutside: core.notePointerOutside,
    acquireHold: (onCleanup) => {
      holds.acquire(onCleanup);
    },
    close: core.close,
  };
}

export function Workbench(props: {
  sidebarHover?: SidebarHover | null;
  expanded(): boolean;
  sidebarWidth(): number;
  setSidebarWidth(width: number): void;
  closeDrawer?(): void;
  previewShown(): boolean;
  previewFullscreen?(): boolean;
  togglePreviewFullscreen?(): void;
  floatingComposer?(): JSX.Element | null;
  previewDialog(): boolean;
  closePreview(): void;
  navigation(peek?: boolean): JSX.Element;
  preview(docked: boolean): JSX.Element;
  preferredSide?(): number;
  /** Stable pane objects keep their mounted conversations through reorder and resize. */
  sides?(): readonly { render(): JSX.Element }[];
  /** A side chat card floating along the selected conversation's right edge.
   * A stable object, so what it renders is mounted once. */
  card?(): { render(): JSX.Element; anchorTop?: number | null } | null;
  children: JSX.Element;
}) {
  const preferredPreviewWidth = signal(platform.idiom === 'terminal' ? 48 * CELL : 62 * CELL);
  const fullscreen = () => props.previewFullscreen?.() ?? false;
  const card = () => props.card?.() ?? null;
  const preview = () => props.previewShown() && canDockPreview();
  const browser = () =>
    isBrowserDocked({
      expanded: props.expanded(),
      previewShown: props.previewShown(),
      previewFullscreen: fullscreen(),
    });
  const room = () => (fullscreen() ? 0 : sidePaneRoom(browser(), preview()));
  const preferredSide = () => (preview() ? (props.preferredSide?.() ?? -1) : -1);
  const visibleSideCount = () => Math.min(room(), props.sides?.().length ?? 0);
  const focused = signal(false);
  effect(() => {
    if (!focused() || hasOpenModalSurface()) return;
    return keymap.bind('shift+mod+f', () => {
      if (preview()) props.togglePreviewFullscreen?.();
    });
  });
  const centerMin = () =>
    isCompactViewport() ? Math.min(CENTER_MIN, Math.max(0, available())) : CENTER_MIN;
  const terminal = platform.idiom === 'terminal';
  const mobileDrawer = () => isCompactViewport() && props.expanded() && !browser() && !fullscreen();
  const hoverPeekShown = () => Boolean(props.sidebarHover?.shown());
  const showFloatingComposer = () => fullscreen() && props.floatingComposer !== undefined;
  const displayedCard = signal<{ render(): JSX.Element; anchorTop?: number | null } | null>(null);
  effect(() => {
    const next = card();
    if (next !== null) displayedCard.set(next);
  });
  const paneWidth = signal(0);
  const paneHeight = signal(0);
  const paneTop = signal(0);
  let paneRef: ViewRef | undefined;
  let measureSeq = 0;
  const measurePaneTop = () => {
    const seq = ++measureSeq;
    void paneRef
      ?.measure()
      .then((measured) => {
        if (seq === measureSeq && measured) paneTop.set(measured.pagePosition.y);
      })
      .catch(() => {});
  };
  let hadCard = false;
  effect(() => {
    const hasCard = card() !== null;
    if (hasCard && !hadCard) measurePaneTop();
    hadCard = hasCard;
  });
  const effectiveCardWidth = () =>
    computeFloatingSideCardWidth(sideCardWidth(), paneWidth(), SIDE_CARD_EDGE_INSET);
  const panes = () => (
    <>
      <ResizablePanel
        visible={!fullscreen() && (room() > 0 || preferredSide() < 0)}
        minSize={centerMin()}
        style={{ minHeight: 0 }}
      >
        <View
          ref={(node) => {
            paneRef = node;
          }}
          onLayout={({ bounds }) => {
            paneWidth.set(bounds.size.width);
            paneHeight.set(bounds.size.height);
            measurePaneTop();
          }}
          style={{ position: 'relative', flex: 1, minWidth: 0, minHeight: 0 }}
        >
          <View style={{ flex: 1, minWidth: 0, minHeight: 0 }}>{props.children}</View>
          <Presence
            when={card() !== null}
            onClose={() => {
              if (card() === null) displayedCard.set(null);
            }}
            class={
              terminal
                ? undefined
                : `transition-[opacity,transform] duration-${motion.overlayEnter} ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none`
            }
            startingClass={
              terminal
                ? undefined
                : isCompactViewport()
                  ? 'opacity-0 translate-y-[12px]'
                  : 'opacity-0 translate-x-[16px] scale-[0.98]'
            }
            endingClass={
              terminal
                ? undefined
                : isCompactViewport()
                  ? `opacity-0 translate-y-[10px] duration-${motion.overlayExit}`
                  : `opacity-0 translate-x-[12px] scale-[0.98] duration-${motion.overlayExit}`
            }
            style={[
              {
                position: 'absolute',
                top: 0,
                right: 0,
                bottom: 0,
                left: 0,
                zIndex: SIDE_CARD_Z_INDEX,
              },
              { pointerEvents: card() !== null ? 'box-none' : 'none' },
            ]}
          >
            <Each of={displayedCard() ? [displayedCard()!] : []} key={(shown) => shown}>
              {(shown) => {
                const frame = () =>
                  computeFloatingSideCardFrame({
                    containerHeight: paneHeight(),
                    containerTop: paneTop(),
                    anchorTop: shown().anchorTop,
                    minTop: TITLE_BAR_HEIGHT + SIDE_CARD_EDGE_INSET,
                  });
                return (
                  <View
                    style={
                      isCompactViewport()
                        ? [
                            {
                              position: 'absolute',
                              top: 0,
                              right: 0,
                              bottom: 0,
                              left: 0,
                              backgroundColor: C.panel,
                              padding: SIDE_CARD_EDGE_INSET,
                            },
                            { pointerEvents: card() !== null ? 'auto' : 'none' },
                          ]
                        : [
                            {
                              position: 'absolute',
                              top: frame().top,
                              right: SIDE_CARD_EDGE_INSET,
                              bottom: frame().bottom,
                              width: effectiveCardWidth(),
                              minHeight: 0,
                            },
                            { pointerEvents: card() !== null ? 'box-none' : 'none' },
                          ]
                    }
                  >
                    {shown().render()}
                  </View>
                );
              }}
            </Each>
          </Presence>
        </View>
      </ResizablePanel>
      <Each of={props.sides?.() ?? []} key={(pane) => pane}>
        {(pane, index) => (
          <ResizablePanel
            visible={!fullscreen() && sidePaneVisible(index(), room(), preferredSide())}
            minSize={CENTER_MIN}
            style={{ minHeight: 0 }}
          >
            {pane().render()}
          </ResizablePanel>
        )}
      </Each>
      <ResizablePanel
        visible={preview()}
        size={fullscreen() ? undefined : preferredPreviewWidth()}
        minSize={PREVIEW_MIN}
        onResize={({ size }) => {
          if (!fullscreen()) preferredPreviewWidth.set(size);
        }}
        style={{ minHeight: 0 }}
      >
        <If when={preview()}>{props.preview(true)}</If>
      </ResizablePanel>
    </>
  );
  // The desktop's panel holds the panes, so it needs their minimums and its own insets.
  const panesMin = () =>
    (fullscreen()
      ? Math.min(PREVIEW_MIN, Math.max(0, available()))
      : centerMin() * (1 + visibleSideCount()) + (preview() ? PREVIEW_MIN : 0)) +
    inset() * (browser() ? 1 : 2);
  const insets = () => safeArea();
  const bottomInset = () => Math.max(insets().bottom, keyboardFrame().height);
  const SidebarHoverHoldProvider = sidebarHoverHoldContext().Provider;
  return (
    <View
      onFocusIn={() => focused.set(true)}
      onFocusOut={() => focused.set(false)}
      onMouseMove={
        props.sidebarHover?.waitingForExit() ? props.sidebarHover.notePointerOutside : undefined
      }
      onMouseLeave={props.sidebarHover ? props.sidebarHover.notePointerOutside : undefined}
      style={{
        flex: 1,
        flexDirection: 'row',
        minHeight: 0,
        paddingTop: insets().top,
        paddingLeft: insets().left,
        paddingRight: insets().right,
        paddingBottom: bottomInset(),
      }}
    >
      <ResizablePanelGroup
        axis="horizontal"
        handleAccessibilityLabel={tr('Resize workspace panels')}
        // On the desktop the sidebar and the panel part by fill alone.
        handleStyle={{ backgroundColor: platform.idiom === 'terminal' ? C.line : 'transparent' }}
        style={{ flex: 1, minWidth: 0, minHeight: 0, gap: GAP }}
      >
        <ResizablePanel
          visible={browser()}
          size={props.sidebarWidth()}
          minSize={BROWSER_MIN}
          maxSize={BROWSER_MAX}
          onResize={({ size }) => props.setSidebarWidth(size)}
          style={{ minHeight: 0, backgroundColor: C.chrome }}
        >
          <If when={browser()}>{props.navigation()}</If>
        </ResizablePanel>
        {platform.idiom === 'terminal' ? (
          panes()
        ) : (
          <ResizablePanel minSize={panesMin()} style={{ minHeight: 0 }}>
            <View
              style={{
                flex: 1,
                minHeight: 0,
                margin: inset(),
                marginTop: topChromeBar ? 0 : inset(),
                marginLeft: browser() ? 0 : inset(),
                borderRadius: isCompactViewport() ? 0 : radius(12),
                overflow: 'hidden',
                backgroundColor: C.panel,
                // A hairline of ink keeps the panel's edge crisp where its fill is close to the
                // sidebar's.
                borderWidth: lineWidth(),
                borderColor: C.lineSoft,
              }}
            >
              <ResizablePanelGroup
                axis="horizontal"
                handleAccessibilityLabel={tr('Resize workspace panels')}
                handleStyle={{ backgroundColor: C.line }}
                style={{ flex: 1, minWidth: 0, minHeight: 0 }}
              >
                {panes()}
              </ResizablePanelGroup>
              <Presence
                when={showFloatingComposer()}
                class={
                  terminal
                    ? undefined
                    : `transition-[opacity,transform] duration-${motion.overlayEnter} ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none`
                }
                startingClass={terminal ? undefined : 'opacity-0 translate-y-[12px] scale-[0.97]'}
                endingClass={
                  terminal
                    ? undefined
                    : `opacity-0 translate-y-[10px] scale-[0.97] duration-${motion.overlayExit}`
                }
                style={[
                  {
                    position: 'absolute',
                    left: 24,
                    right: 24,
                    bottom: 16,
                    alignItems: 'center',
                  },
                  { pointerEvents: showFloatingComposer() ? 'box-none' : 'none' },
                ]}
              >
                {props.floatingComposer?.()}
              </Presence>
            </View>
          </ResizablePanel>
        )}
      </ResizablePanelGroup>
      <Presence
        when={mobileDrawer()}
        class={
          terminal
            ? undefined
            : `transition-opacity duration-${motion.overlayEnter} ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none`
        }
        startingClass={terminal ? undefined : 'opacity-0'}
        endingClass={terminal ? undefined : `opacity-0 duration-${motion.overlayExit}`}
        style={[
          {
            position: 'absolute',
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
            flexDirection: 'row',
          },
          { pointerEvents: mobileDrawer() ? 'auto' : 'none' },
        ]}
      >
        <View
          style={{
            width: Math.min(320, Math.max(260, Math.floor(windowSize().width * 0.84))),
            backgroundColor: C.chrome,
            overflow: 'hidden',
            paddingTop: insets().top,
            paddingLeft: insets().left,
            paddingBottom: bottomInset(),
            ...(terminal || reduceMotion()
              ? {}
              : {
                  transform: [{ translateX: mobileDrawer() ? 0 : -24 }],
                  transition: `transform ${mobileDrawer() ? motion.overlayEnter : motion.overlayExit}ms ${motion.easeDrawer}`,
                }),
          }}
        >
          {props.navigation()}
        </View>
        <View
          onPress={() => {
            if (mobileDrawer()) props.closeDrawer?.();
          }}
          style={{
            flex: 1,
            backgroundColor: C.scrim,
          }}
        />
      </Presence>
      <If when={!browser() && !fullscreen()}>
        <Presence
          when={hoverPeekShown()}
          class={
            terminal
              ? undefined
              : `transition-[opacity,transform] duration-${motion.overlayEnter} ease-[cubic-bezier(0.32,0.72,0,1)] motion-reduce:transition-none`
          }
          startingClass={terminal ? undefined : 'opacity-0 -translate-x-[16px]'}
          endingClass={
            terminal ? undefined : `opacity-0 -translate-x-[16px] duration-${motion.overlayExit}`
          }
          style={[
            {
              position: 'absolute',
              left: 0,
              top: 0,
              bottom: 0,
              zIndex: 20,
              width: Math.min(props.sidebarWidth(), available()),
              backgroundColor: C.chrome,
              borderRightWidth: lineWidth(),
              borderRightColor: C.lineSoft,
              boxShadow: floatingElevation(),
              overflow: 'hidden',
            },
            { pointerEvents: hoverPeekShown() ? 'auto' : 'none' },
          ]}
        >
          <SidebarHoverHoldProvider value={props.sidebarHover!.acquireHold}>
            <View
              onMouseEnter={() => {
                if (hoverPeekShown()) props.sidebarHover?.hoverOverlay(true);
              }}
              onMouseLeave={() => {
                if (hoverPeekShown()) props.sidebarHover?.hoverOverlay(false);
              }}
              style={{ flex: 1, minHeight: 0 }}
            >
              {props.navigation(true)}
            </View>
          </SidebarHoverHoldProvider>
        </Presence>
      </If>
      <WindowDialog
        open={props.previewDialog()}
        {...dialogMotionProps()}
        closeOnEscape={false}
        closeOnBackdropPress={false}
        closeOnSwipe={false}
        onCancel={({ reason }) => {
          if (reason !== 'backdropPress') inputAction(props.closePreview, null)();
        }}
        backdropStyle={platform.idiom === 'terminal' ? undefined : { backgroundColor: C.scrim }}
        style={{
          flex: 1,
          paddingTop: dialogTop(8) + insets().top,
          paddingLeft: 8 + insets().left,
          paddingRight: 8 + insets().right,
          paddingBottom: 8 + bottomInset(),
          ...(platform.idiom === 'terminal' ? { backgroundColor: C.scrim } : {}),
        }}
      >
        {props.preview(false)}
      </WindowDialog>
    </View>
  );
}
