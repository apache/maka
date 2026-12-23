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
  computed,
  createAnimatedValue,
  Easing,
  untracked,
  context,
  effect,
  inputAction,
  Image,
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
import brandMark from './assets/tray-bold.svg';
import { C, dropdownMotionProps, motion, radius, SidebarToggle } from './ui';
import { tr, isRtlLayout } from './locale';
import {
  dialogTop,
  ownTitleBar,
  PANEL_INSET,
  TITLE_BAR_HEIGHT,
  TOP_CHROME_HEIGHT,
  inlineTitleBar,
  windowDrag,
  controlsLeft,
  inlineToggleStart,
  controlsRight,
  topChromeEdgePadding,
} from './chrome';
import {
  BROWSER_MAX,
  insetLayout,
  PAGE_MIN,
  PAGE_RADIUS,
  SECOND_MIN,
  SECOND_WIDTH,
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
import { hasOpenModalSurface, WindowDialog } from './ModalDialog';
import {
  createHoldRegistry,
  createSidebarHoverCore,
  supportsSidebarHoverPeek,
} from './sidebarHoverCore';

const CELL = WORKBENCH_CELL;
const terminal = platform.idiom === 'terminal';
export { DEFAULT_SIDEBAR_WIDTH, MOBILE_BREAKPOINT, SIDE_CARD_WIDTH };
const usableWidth = () => windowSize().width - safeArea().left - safeArea().right;
export const isCompactViewport = () => usableWidth() < MOBILE_BREAKPOINT;
const GAP = platform.idiom === 'terminal' ? CELL : 0;
const inset = () => (terminal ? 0 : PANEL_INSET);
const available = () => usableWidth() - 2 * inset();
/** Clamped on narrow windows so the floating card fits comfortably inside the viewport. */
export const sideCardWidth = () =>
  Math.max(0, Math.min(SIDE_CARD_WIDTH, Math.floor(available() * 0.48)));

export function workbenchLayout(sidebar: number, sides: number, preview: boolean) {
  if (!terminal) {
    return insetLayout(usableWidth(), sidebar, sides, preview);
  }
  const canDock = canDockBrowserWidth(available(), preview, GAP);
  const previewDocked = preview && canDockPreviewWidth(available(), GAP);
  return {
    canDock,
    previewDocked,
    sideLimit: 0,
    slots: sidePaneRoomWidth(available(), canDock, previewDocked),
    sideOverlay: false,
    maxSidebar: BROWSER_MAX,
    navigationWidth: sidebar,
  };
}

export const isBrowserDocked = (options: {
  expanded: boolean;
  previewShown?: boolean;
  previewFullscreen?: boolean;
}) =>
  options.expanded &&
  workbenchLayout(
    DEFAULT_SIDEBAR_WIDTH,
    0,
    Boolean(options.previewShown) && !options.previewFullscreen,
  ).canDock;
export const canDockPreview = () => workbenchLayout(DEFAULT_SIDEBAR_WIDTH, 0, true).previewDocked;

export function sidePaneVisible(index: number, slots: number, preferred: number) {
  if (index < 0) return false;
  if (preferred < slots) return index < slots;
  return index === preferred || index < slots - 1;
}

export function createPreviewDialog(props: { shown(): boolean; suppressed(): boolean }) {
  return () => props.shown() && !canDockPreview() && !props.suppressed();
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

export function WorkbenchTitleBar(props: {
  showToggle: boolean;
  expanded: boolean;
  toggle(): void;
  hover?: SidebarHover['hover'];
  buttonRef?: (node: ViewRef) => void;
  children?: JSX.Element;
}) {
  const inline = () => inlineTitleBar && !isCompactViewport();
  return (
    <View
      testID="top-chrome-bar"
      web={{ element: 'header' }}
      desktop={windowDrag}
      style={{
        direction: isRtlLayout() ? 'rtl' : 'inherit',
        ...(inline()
          ? {
              position: 'absolute' as const,
              start: inlineToggleStart(),
              top: 0,
              zIndex: 40,
            }
          : { paddingTop: safeArea().top }),
        height: inline()
          ? TITLE_BAR_HEIGHT
          : (isCompactViewport() ? 44 : TOP_CHROME_HEIGHT) + safeArea().top,
        flexShrink: 0,
        flexDirection: 'row',
        alignItems: 'center',
        paddingLeft: inline() ? 0 : topChromeEdgePadding(controlsLeft(true), 16) + safeArea().left,
        paddingRight: inline() ? 0 : topChromeEdgePadding(controlsRight(true)) + safeArea().right,
        gap: 8,
        backgroundColor: inline() ? 'transparent' : C.chrome,
      }}
    >
      <If when={!inline()}>
        <View style={{ width: 36, height: 36, alignItems: 'center', justifyContent: 'center' }}>
          <Image
            accessibilityElementsHidden
            src={brandMark}
            style={{
              width: 18,
              height: 18,
              objectFit: 'contain',
              flexShrink: 0,
              pointerEvents: 'none',
              tintColor: C.text,
            }}
          />
        </View>
      </If>
      <If when={props.showToggle}>
        <View
          style={{
            transform: [
              {
                translateX:
                  props.expanded && !isCompactViewport() && !reduceMotion()
                    ? isRtlLayout()
                      ? -8
                      : 8
                    : 0,
              },
            ],
            transition:
              reduceMotion() || isCompactViewport()
                ? undefined
                : 'transform 580ms cubic-bezier(0.32,0.72,0,1)',
          }}
        >
          <SidebarToggle
            buttonRef={props.buttonRef}
            menu={isCompactViewport()}
            expanded={props.expanded}
            toggle={props.toggle}
            hover={props.hover}
          />
        </View>
      </If>
      {props.children}
      <View style={{ flex: 1, minWidth: 0 }} />
    </View>
  );
}

export function Workbench(props: {
  sidebarHover?: SidebarHover | null;
  expanded(): boolean;
  sidebarWidth(): number;
  setSidebarWidth(width: number): void;
  closeDrawer?(): void;
  closeSide?(index: number): void;
  visible?(): boolean;
  navigationLabel?: string;
  previewShown(): boolean;
  previewFullscreen?(): boolean;
  togglePreviewFullscreen?(): void;
  floatingComposer?(): JSX.Element | null;
  previewDialog(): boolean;
  closePreview(): void;
  navigation(peek?: boolean): JSX.Element;
  preview(docked: () => boolean): JSX.Element;
  preferredSide?(): number;
  /** Stable pane objects keep their mounted conversations through reorder and resize. */
  sides?(): readonly { render(): JSX.Element }[];
  /** A side chat card floating along the selected conversation's right edge.
   * A stable object, so what it renders is mounted once. */
  card?(): { render(): JSX.Element; anchorTop?: number | null } | null;
  children: JSX.Element;
}) {
  const preferredPreviewWidth = signal(terminal ? 48 * CELL : SECOND_WIDTH);
  const fullscreen = () => props.previewFullscreen?.() ?? false;
  const card = () => props.card?.() ?? null;
  const layout = computed(() =>
    workbenchLayout(
      props.sidebarWidth(),
      fullscreen() ? 0 : (props.sides?.().length ?? 0),
      props.previewShown() && !fullscreen(),
    ),
  );
  const preview = () => fullscreen() || layout().previewDocked;
  const browser = () => props.expanded() && layout().canDock;
  const room = () => (fullscreen() ? 0 : layout().slots);
  const sideOverlay = () => !fullscreen() && layout().sideOverlay;
  const previewOverlay = () => !terminal && props.previewShown() && !preview();
  const mobileDrawer = () => !terminal && isCompactViewport() && props.expanded() && !fullscreen();
  const covered = () => sideOverlay() || previewOverlay();
  const preferredSide = () => (preview() ? (props.preferredSide?.() ?? -1) : -1);
  const visibleSideCount = () => Math.min(room(), props.sides?.().length ?? 0);
  const focused = signal(false);
  effect(() => {
    if (!focused() || hasOpenModalSurface()) return;
    return keymap.bind('shift+mod+f', () => {
      if (preview()) props.togglePreviewFullscreen?.();
    });
  });
  effect(() => {
    if (!covered() || mobileDrawer() || props.visible?.() === false || hasOpenModalSurface())
      return;
    return keymap.bind(
      'escape',
      () => {
        if (previewOverlay()) props.closePreview();
        else props.closeSide?.(Math.max(0, preferredSide()));
      },
      { when: 'notEditing' },
    );
  });
  const centerMin = () => Math.min(terminal ? CENTER_MIN : PAGE_MIN, Math.max(0, available()));
  const hoverPeekShown = () => Boolean(props.sidebarHover?.shown()) && !browser() && !fullscreen();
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
  const splitDirection = () =>
    terminal
      ? {}
      : {
          direction: 'ltr' as const,
          flexDirection: isRtlLayout() ? ('row-reverse' as const) : ('row' as const),
        };
  const contentDirection = () => (isRtlLayout() ? ('rtl' as const) : ('ltr' as const));
  const cardStyle = () =>
    terminal
      ? { minHeight: 0 }
      : {
          minHeight: 0,
          direction: contentDirection(),
          borderRadius: radius(PAGE_RADIUS),
          overflow: 'hidden' as const,
          backgroundColor: C.panel,
        };
  const overlayWidth = () => Math.min(SECOND_WIDTH, available());
  const panes = () => (
    <>
      <ResizablePanel
        visible={!fullscreen()}
        minSize={centerMin()}
        accessibilityElementsHidden={covered()}
        style={{ ...cardStyle(), pointerEvents: covered() ? 'none' : 'auto' }}
      >
        <View
          disabled={covered()}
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
                              end: SIDE_CARD_EDGE_INSET,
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
            visible={
              !fullscreen() && sidePaneVisible(index(), sideOverlay() ? 1 : room(), preferredSide())
            }
            minSize={terminal ? CENTER_MIN : sideOverlay() ? 0 : SECOND_MIN}
            size={terminal ? undefined : SECOND_WIDTH}
            style={
              sideOverlay()
                ? {
                    ...cardStyle(),
                    position: 'absolute',
                    top: 0,
                    bottom: 0,
                    start: Math.max(0, paneWidth() - overlayWidth()),
                    width: overlayWidth(),
                    zIndex: 10,
                    borderStartWidth: 1,
                    borderStartColor: C.lineSoft,
                  }
                : cardStyle()
            }
          >
            <View
              disabled={previewOverlay()}
              accessibilityElementsHidden={previewOverlay()}
              style={{ flex: 1, minHeight: 0 }}
            >
              {pane().render()}
            </View>
          </ResizablePanel>
        )}
      </Each>
      <ResizablePanel
        visible={preview() || previewOverlay()}
        size={fullscreen() ? undefined : preferredPreviewWidth()}
        minSize={terminal ? PREVIEW_MIN : previewOverlay() ? 0 : SECOND_MIN}
        onResize={({ size }) => {
          if (!fullscreen()) preferredPreviewWidth.set(size);
        }}
        style={
          previewOverlay()
            ? {
                ...cardStyle(),
                position: 'absolute',
                top: 0,
                bottom: 0,
                left: 0,
                right: 0,
                zIndex: 11,
              }
            : cardStyle()
        }
      >
        <If when={terminal ? preview() : props.previewShown()}>{props.preview(preview)}</If>
      </ResizablePanel>
    </>
  );
  const panesMin = () =>
    centerMin() +
    (fullscreen() ? 0 : (visibleSideCount() + Number(preview())) * (SECOND_MIN + PANEL_INSET)) +
    inset() * (browser() ? 1 : 2);
  const insets = () => safeArea();
  const bottomInset = () => Math.max(insets().bottom, keyboardFrame().height);
  const mode = () =>
    terminal ? 'closed' : browser() ? 'docked' : mobileDrawer() ? 'menu' : 'closed';
  const motionless = () => terminal || reduceMotion();
  let pageFrame: ViewRef | undefined;
  let previous = untracked(mode);
  const menu = createAnimatedValue(previous === 'menu' ? 1 : 0);
  const menuSettled = signal(previous === 'menu');
  // NSH reports onResize only on release. Its child gets the live frame throughout the drag.
  const navigationWidth = signal<number | null>(null);
  const navMounted = signal(previous !== 'closed');
  const opacity = createAnimatedValue(previous === 'closed' ? 0 : 1);
  const curve = Easing.bezier(0.32, 0.72, 0, 1);
  effect(() => {
    const from = previous;
    const to = mode();
    if (from === to) return;
    previous = to;
    const compact = isCompactViewport();
    const reduced = motionless();
    const opening = to !== 'closed';
    if (from === 'menu' || to === 'menu') {
      menuSettled.set(false);
      if (!compact) menu.set(0);
      else
        void menu
          .timing(opening ? 1 : 0, { duration: reduced ? 150 : 680, easing: curve })
          .then(({ finished }) => {
            if (finished && to === 'menu') menuSettled.set(true);
          });
    } else if (!reduced && !compact && (props.visible?.() ?? true)) {
      pageFrame?.animateLayout({ type: 'bezier', bezier: [0.32, 0.72, 0, 1], duration: 580 });
    }
    if (opening) navMounted.set(true);
    void opacity
      .timing(opening ? 1 : 0, {
        duration: reduced ? 150 : compact ? 680 : 290,
        delay: opening && !compact && !reduced ? 290 : 0,
        easing: curve,
      })
      .then(({ finished }) => {
        if (finished && !opening) navMounted.set(false);
      });
  });
  const peekMounted = signal(false);
  const peekOpacity = createAnimatedValue(0);
  if (props.sidebarHover)
    effect(() => {
      const open = hoverPeekShown();
      if (!open && !untracked(peekMounted)) return;
      if (open) peekMounted.set(true);
      void peekOpacity
        .timing(open ? 1 : 0, {
          duration: motionless() ? 150 : open ? motion.overlayEnter : motion.overlayExit,
          easing: curve,
        })
        .then(({ finished }) => {
          if (finished && !open) peekMounted.set(false);
        });
    });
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
        overflow: 'hidden',
        direction: isRtlLayout() ? 'rtl' : 'inherit',
        paddingLeft: insets().left,
        paddingRight: insets().right,
        paddingBottom: bottomInset(),
      }}
    >
      <If when={navMounted()}>
        <View
          web={{ element: 'nav' }}
          role="navigation"
          accessibilityLabel={props.navigationLabel ?? tr('Conversations')}
          accessibilityElementsHidden={mode() === 'closed'}
          disabled={mode() === 'closed'}
          style={{
            opacity,
            transform:
              isCompactViewport() && !motionless() ? [{ scale: menu.mul(0.28).add(0.72) }] : [],
            position: 'absolute',
            top: 0,
            bottom: bottomInset(),
            start: isRtlLayout() ? insets().right : insets().left,
            width: isCompactViewport()
              ? usableWidth()
              : (navigationWidth() ?? layout().navigationWidth),
            overflow: 'hidden',
            pointerEvents: mode() === 'closed' ? 'none' : 'auto',
          }}
        >
          {props.navigation()}
        </View>
      </If>
      <View
        accessibilityElementsHidden={mobileDrawer()}
        disabled={mobileDrawer()}
        style={{
          flex: 1,
          minWidth: 0,
          minHeight: 0,
          visibility: menuSettled() ? 'hidden' : 'visible',
          pointerEvents: mobileDrawer() ? 'none' : 'box-none',
          opacity: motionless() ? menu.interpolate({ inputRange: [0, 1], outputRange: [1, 0] }) : 1,
          transform: motionless()
            ? []
            : [{ translateX: menu.mul(windowSize().width * (isRtlLayout() ? -1 : 1)) }],
        }}
      >
        <ResizablePanelGroup
          axis="horizontal"
          handleAccessibilityLabel={tr('Resize workspace panels')}
          handleStyle={{ backgroundColor: platform.idiom === 'terminal' ? C.line : 'transparent' }}
          style={{
            ...splitDirection(),
            flex: 1,
            minWidth: 0,
            minHeight: 0,
            gap: GAP,
            pointerEvents: 'box-none',
          }}
        >
          <ResizablePanel
            visible={browser()}
            size={props.sidebarWidth()}
            minSize={BROWSER_MIN}
            maxSize={Math.max(BROWSER_MIN, layout().maxSidebar)}
            onResize={({ size }) => props.setSidebarWidth(size)}
            style={{ minHeight: 0, pointerEvents: terminal ? 'auto' : 'none' }}
          >
            {terminal ? (
              <If when={browser()}>{props.navigation()}</If>
            ) : (
              <View
                style={{ flex: 1 }}
                onLayout={({ bounds }) => {
                  if (bounds.size.width > 0) navigationWidth.set(bounds.size.width);
                }}
              />
            )}
          </ResizablePanel>
          {platform.idiom === 'terminal' ? (
            panes()
          ) : (
            <ResizablePanel minSize={panesMin()} style={{ minHeight: 0 }}>
              <View
                ref={(node) => {
                  pageFrame = node;
                }}
                style={{
                  flex: 1,
                  minHeight: 0,
                  direction: contentDirection(),
                  margin: inset(),
                  marginStart: browser() ? 0 : inset(),
                }}
              >
                <ResizablePanelGroup
                  axis="horizontal"
                  handleAccessibilityLabel={tr('Resize workspace panels')}
                  disabled={covered()}
                  handleStyle={{ backgroundColor: 'transparent' }}
                  style={{
                    ...splitDirection(),
                    flex: 1,
                    minWidth: 0,
                    minHeight: 0,
                    gap: PANEL_INSET,
                  }}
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
      </View>
      <If when={terminal && isCompactViewport() && props.expanded() && !browser()}>
        <View
          style={{
            position: 'absolute',
            top: 0,
            bottom: 0,
            left: 0,
            right: 0,
            flexDirection: 'row',
          }}
        >
          <View
            style={{
              width: Math.min(320, Math.max(260, Math.floor(windowSize().width * 0.84))),
              backgroundColor: C.chrome,
              overflow: 'hidden',
            }}
          >
            {props.navigation()}
          </View>
          <View onPress={props.closeDrawer} style={{ flex: 1, backgroundColor: C.scrim }} />
        </View>
      </If>
      <If when={peekMounted() && !browser() && !fullscreen()}>
        <View
          role="navigation"
          accessibilityLabel={props.navigationLabel ?? tr('Conversations')}
          accessibilityElementsHidden={!hoverPeekShown()}
          disabled={!hoverPeekShown()}
          style={[
            {
              opacity: peekOpacity,
              transform: motionless()
                ? []
                : [{ translateX: peekOpacity.sub(1).mul(isRtlLayout() ? -16 : 16) }],
              position: 'absolute',
              start: 0,
              top: 0,
              bottom: 0,
              zIndex: 20,
              width: Math.min(layout().navigationWidth, available()),
              borderEndWidth: 1,
              borderEndColor: C.lineSoft,
              backgroundColor: C.chrome,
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
        </View>
      </If>
      <WindowDialog
        open={terminal && props.previewDialog()}
        closeOnEscape={false}
        closeOnBackdropPress={false}
        closeOnSwipe={false}
        onCancel={({ reason }) => {
          if (reason !== 'backdropPress') inputAction(props.closePreview, null)();
        }}
        style={{
          flex: 1,
          paddingTop: dialogTop(8) + insets().top,
          paddingLeft: 8 + insets().left,
          paddingRight: 8 + insets().right,
          paddingBottom: 8 + bottomInset(),
          backgroundColor: C.scrim,
        }}
      >
        {props.preview(() => false)}
      </WindowDialog>
    </View>
  );
}
