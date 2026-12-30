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
  type GestureResponderEvent,
  type JSX,
  type ViewRef,
} from 'nsh';
import {
  ContextMenu as BaseContextMenu,
  Menu as BaseMenu,
  Popover as BasePopover,
  Presence,
  ResizablePanel,
  ResizablePanelGroup,
} from 'nsh/base';
import { WorkbenchInput as BaseInput } from './WorkbenchInput';
import brandMark from './assets/tray-bold.svg';
import {
  C,
  dropdownMotionProps,
  insetPanelShadow,
  lineWidth,
  motion,
  radius,
  SidebarToggle,
} from './ui';
import { tr, isRtlLayout } from './locale';
import {
  dialogTop,
  ownTitleBar,
  PANEL_INSET,
  TITLE_BAR_HEIGHT,
  isCompactViewport,
  panelTopInset,
  usableWidth,
  windowTitleBarHeight,
  inlineTitleBar,
  windowDrag,
  controlsLeft,
  inlineToggleStart,
  sidebarToggleSize,
  controlsRight,
  topChromeEdgePadding,
} from './chrome';
import {
  terminalWorkbenchLayout,
  insetLayout,
  PAGE_MIN,
  PAGE_RADIUS,
  SECOND_MIN,
  SECOND_WIDTH,
  BROWSER_MIN,
  CENTER_MIN,
  computeFloatingSideCardPlacement,
  computeFloatingSideCardWidth,
  createSideCardDragController,
  DEFAULT_SIDEBAR_WIDTH,
  edgeGive,
  MOBILE_BREAKPOINT,
  PREVIEW_MIN,
  SIDE_CARD_EDGE_INSET,
  SIDE_CARD_WIDTH,
  SIDE_CARD_Z_INDEX,
  WORKBENCH_CELL,
  sidePaneVisible,
  type FloatingSideCardPosition,
} from './sideCardLayout';
import { sidebarPreferences } from './sidebarPreferences';
import { sideCardDragContext, type SideCardDragHandle } from './SideQuestionCard';
import { hasOpenModalSurface, WindowDialog } from './ModalDialog';
import {
  createHoldRegistry,
  createSidebarHoverCore,
  supportsSidebarHoverPeek,
} from './sidebarHoverCore';

const CELL = WORKBENCH_CELL;
const terminal = platform.idiom === 'terminal';
export { DEFAULT_SIDEBAR_WIDTH, MOBILE_BREAKPOINT, SIDE_CARD_WIDTH, isCompactViewport };
const inlineSidebarTitle = () => inlineTitleBar && !isCompactViewport();
export const sidebarTopInset = () => (terminal ? 12 : inlineTitleBar ? 0 : safeArea().top);
const sidebarTitleHeight = () => windowTitleBarHeight() + sidebarTopInset();
const titleButtonSize = 28;
export const sidebarActionGap = 2;
const brandWidth = 36;
const titleGap = 8;
export const sidebarTitleButtonStyle = () =>
  ({
    width: titleButtonSize,
    height: titleButtonSize,
    flexShrink: 0,
    alignItems: 'center',
    justifyContent: 'center',
    borderRadius: radius(8),
  }) as const;
const titleStart = () =>
  inlineSidebarTitle() ? inlineToggleStart() : topChromeEdgePadding(controlsLeft(true), 16);
const sidebarMin = () => {
  if (terminal) return BROWSER_MIN;
  const leading =
    titleStart() + (inlineSidebarTitle() ? 0 : brandWidth + titleGap) + sidebarToggleSize();
  return Math.max(
    BROWSER_MIN,
    leading + titleGap + 3 * titleButtonSize + 2 * sidebarActionGap + PANEL_INSET,
  );
};
const GAP = platform.idiom === 'terminal' ? CELL : 0;
const inset = () => (terminal ? 0 : PANEL_INSET);
const available = () => usableWidth() - 2 * inset();
/** Clamped on narrow windows so the floating card fits comfortably inside the viewport. */
export const sideCardWidth = () =>
  Math.max(0, Math.min(SIDE_CARD_WIDTH, Math.floor(available() * 0.48)));

export function workbenchLayout(sidebar: number, sides: number, preview: boolean) {
  if (!terminal) {
    return insetLayout(usableWidth(), sidebar, sides, preview, sidebarMin());
  }
  return terminalWorkbenchLayout(available(), sidebar, preview);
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

export { sidePaneVisible };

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
  return (
    <View
      testID="top-chrome-bar"
      web={{ element: 'header' }}
      desktop={windowDrag}
      style={{
        direction: isRtlLayout() ? 'rtl' : 'inherit',
        ...(props.showToggle
          ? { position: 'absolute' as const, start: 0, top: 0, zIndex: 40 }
          : {}),
        paddingTop: sidebarTopInset(),
        height: sidebarTitleHeight(),
        flexShrink: 0,
        flexDirection: 'row',
        alignItems: 'center',
        paddingStart: titleStart() + safeArea().left,
        paddingEnd: props.showToggle
          ? 0
          : topChromeEdgePadding(controlsRight(true)) + safeArea().right,
        gap: titleGap,
        backgroundColor: props.showToggle ? 'transparent' : C.chrome,
      }}
    >
      <If when={!inlineSidebarTitle()}>
        <View style={{ width: brandWidth, alignItems: 'center', justifyContent: 'center' }}>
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
        <SidebarToggle
          buttonRef={props.buttonRef}
          menu={isCompactViewport()}
          expanded={props.expanded}
          toggle={props.toggle}
          hover={props.hover}
        />
      </If>
      {props.children}
    </View>
  );
}

export function Workbench(props: {
  sidebarHover?: SidebarHover | null;
  expanded(): boolean;
  drawerOpen?(): boolean;
  sidebarWidth(): number;
  setSidebarWidth(width: number): void;
  closeDrawer?(): void;
  closeSide?(index: number): void;
  visible?(): boolean;
  navigationLabel?: string;
  compactPreview?(): boolean;
  previewShown(): boolean;
  previewFullscreen?(): boolean;
  togglePreviewFullscreen?(): void;
  floatingComposer?(): JSX.Element | null;
  previewDialog(): boolean;
  closePreview(): void;
  navigation(peek: () => boolean): JSX.Element;
  preview(docked: () => boolean): JSX.Element;
  preferredSide?(): number;
  /** Stable pane objects keep their mounted conversations through reorder and resize. */
  sides?(): readonly { render(): JSX.Element }[];
  /** A side chat card floating along the selected conversation's right edge.
   * A stable object, so what it renders is mounted once. */
  card?(): {
    render(): JSX.Element;
    anchorTop?: number | null;
  } | null;
  children: JSX.Element;
}) {
  const terminalWidth = signal(48 * CELL);
  const preferredPreviewWidth = () =>
    terminal
      ? terminalWidth()
      : props.compactPreview?.()
        ? SECOND_WIDTH
        : sidebarPreferences.stage.value().width;
  const fullscreen = () => props.previewFullscreen?.() ?? false;
  const card = () => props.card?.() ?? null;
  const layout = computed(() =>
    workbenchLayout(
      props.sidebarWidth(),
      fullscreen() || props.visible?.() === false ? 0 : (props.sides?.().length ?? 0),
      props.previewShown() && !fullscreen() && (!props.compactPreview?.() || canDockPreview()),
    ),
  );
  const preview = () => fullscreen() || layout().previewDocked;
  const browser = () => props.expanded() && layout().canDock;
  const room = () => (fullscreen() || props.visible?.() === false ? 0 : layout().slots);
  const sideOverlay = () => !fullscreen() && layout().sideOverlay;
  const previewOverlay = () => !terminal && props.previewShown() && !preview();
  const mobileDrawer = () => !terminal && isCompactViewport() && props.expanded() && !fullscreen();
  const covered = () => sideOverlay() || previewOverlay();
  const preferredSide = () => (preview() ? (props.preferredSide?.() ?? -1) : -1);
  const closeSideOverlay = () => props.closeSide?.(Math.max(0, preferredSide()));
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
        else closeSideOverlay();
      },
      { when: 'notEditing' },
    );
  });
  const centerMin = () => Math.min(terminal ? CENTER_MIN : PAGE_MIN, Math.max(0, available()));
  const drawer = () =>
    !terminal &&
    !!props.drawerOpen?.() &&
    !isCompactViewport() &&
    !layout().canDock &&
    !fullscreen();
  const hoverPeekShown = () => Boolean(props.sidebarHover?.shown()) && !browser() && !fullscreen();
  const showFloatingComposer = () => fullscreen() && props.floatingComposer !== undefined;
  const displayedCard = signal<{
    render(): JSX.Element;
    anchorTop?: number | null;
  } | null>(null);
  effect(() => {
    const next = card();
    if (next !== null) displayedCard.set(next);
  });
  const paneWidth = signal(0);
  const paneHeight = signal(0);
  const paneTop = signal(0);
  const panelWidth = signal(0);
  const panelHeight = signal(0);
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
  const rtl = computed(() => !terminal && isRtlLayout());
  const splitDirection = terminal
    ? {}
    : { direction: 'ltr' as const, flexDirection: 'row' as const };
  const contentDirection = (): 'rtl' | 'ltr' => (rtl() ? 'rtl' : 'ltr');
  const panels = (...items: Array<() => JSX.Element>) => (
    <Each of={rtl() ? items.slice().reverse() : items} key={(panel) => panel}>
      {(panel) => panel()()}
    </Each>
  );
  const cardStyle = () =>
    terminal
      ? { minHeight: 0 }
      : {
          minHeight: 0,
          direction: contentDirection(),
          borderRadius: radius(PAGE_RADIUS),
          borderWidth: 1,
          boxShadow: insetPanelShadow(),
          borderColor: C.lineSoft,
          overflow: 'hidden' as const,
          backgroundColor: C.panel,
        };
  const overlayWidth = () => Math.min(SECOND_WIDTH, available());
  const floatingWidth = () => (props.compactPreview?.() ? overlayWidth() : available());
  const SideCardDragProvider = sideCardDragContext().Provider;
  const sideCardVisible = () => !fullscreen() && !covered();
  const floatingCard = () => (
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
          ...(sideCardVisible() ? {} : { display: 'none' }),
        },
        { pointerEvents: card() !== null && sideCardVisible() ? 'box-none' : 'none' },
      ]}
    >
      <Each of={displayedCard() ? [displayedCard()!] : []} key={(shown) => shown}>
        {(shown) => {
          const customPosition = signal<FloatingSideCardPosition | null>(null);
          const dragging = signal(false);
          const canDrag = () =>
            !terminal && !isCompactViewport() && card() !== null && sideCardVisible();
          const placementBounds = () => {
            const containerWidth = panelWidth() > 0 ? panelWidth() : paneWidth();
            const containerHeight = panelHeight() > 0 ? panelHeight() : paneHeight();
            return {
              containerWidth,
              containerHeight,
              containerTop: paneTop(),
              defaultAnchorWidth: paneWidth() > 0 ? paneWidth() : containerWidth,
              rtl: rtl(),
              anchorTop: shown().anchorTop,
              minTop: TITLE_BAR_HEIGHT + SIDE_CARD_EDGE_INSET,
              cardWidth: effectiveCardWidth(),
            };
          };
          const placement = () =>
            computeFloatingSideCardPlacement({
              ...placementBounds(),
              position: customPosition(),
            });
          const drag = createSideCardDragController({
            canDrag,
            getPlacement: () => untracked(placement),
            getBounds: () => untracked(placementBounds),
            getCustomPosition: () => untracked(customPosition),
            setCustomPosition: customPosition.set,
            setDragging: dragging.set,
          });

          effect(() => {
            if (!canDrag() && untracked(dragging)) drag.cancel();
          });
          effect(() => {
            if (dragging()) return keymap.bind('escape', drag.cancel, { when: 'always' });
          });
          cleanup(drag.dispose);

          const dragHandle: SideCardDragHandle = {
            enabled: canDrag,
            dragging,
            start: (event: GestureResponderEvent) => {
              drag.start(event);
            },
            move: (event: GestureResponderEvent) => {
              drag.move(event);
            },
            release: (event: GestureResponderEvent) => {
              drag.release(event);
            },
            terminate: drag.terminate,
          };

          const floatingStyle = () => {
            if (isCompactViewport()) {
              return [
                {
                  position: 'absolute' as const,
                  top: 0,
                  right: 0,
                  bottom: 0,
                  left: 0,
                  backgroundColor: C.panel,
                  padding: SIDE_CARD_EDGE_INSET,
                },
                { pointerEvents: card() !== null ? ('auto' as const) : ('none' as const) },
              ];
            }
            const current = placement();
            return [
              {
                position: 'absolute' as const,
                top: current.top,
                ...(current.left !== null ? { left: current.left } : { end: SIDE_CARD_EDGE_INSET }),
                bottom: current.bottom,
                width: effectiveCardWidth(),
                minHeight: 0,
              },
              { pointerEvents: card() !== null ? ('box-none' as const) : ('none' as const) },
            ];
          };

          return (
            <View style={floatingStyle()}>
              <SideCardDragProvider value={dragHandle}>{shown().render()}</SideCardDragProvider>
            </View>
          );
        }}
      </Each>
    </Presence>
  );
  const primaryPanel = () => (
    <ResizablePanel visible={!fullscreen()} minSize={centerMin()} style={cardStyle()}>
      <View
        disabled={covered()}
        accessibilityElementsHidden={covered()}
        ref={(node) => {
          paneRef = node;
        }}
        onLayout={({ bounds }) => {
          paneWidth.set(bounds.size.width);
          paneHeight.set(bounds.size.height);
          measurePaneTop();
        }}
        style={{
          position: 'relative',
          flex: 1,
          minWidth: 0,
          minHeight: 0,
          pointerEvents: covered() ? 'none' : 'auto',
        }}
      >
        <View style={{ flex: 1, minWidth: 0, minHeight: 0 }}>{props.children}</View>
        {terminal ? floatingCard() : null}
      </View>
      <If when={props.compactPreview?.() && !stageDocked() && stageMounted()}>
        <View
          role="button"
          accessibilityLabel={tr('Close side pane')}
          disabled={!previewOverlay()}
          onPress={props.closePreview}
          style={{
            position: 'absolute',
            top: 0,
            bottom: 0,
            left: 0,
            right: 0,
            pointerEvents: previewOverlay() ? 'auto' : 'none',
            backgroundColor: C.scrim,
            opacity: stageOpacity.mul(0.5),
          }}
        />
      </If>
      <If when={sideOverlay() && !previewOverlay()}>
        <View
          role="button"
          accessibilityLabel={tr('Close side pane')}
          onPress={closeSideOverlay}
          style={{
            position: 'absolute',
            top: 0,
            bottom: 0,
            left: 0,
            right: 0,
            backgroundColor: C.scrim,
            opacity: 0.5,
          }}
        />
      </If>
    </ResizablePanel>
  );
  const sides = () => props.sides?.() ?? [];
  const sidePanels = () => (
    <Each of={rtl() ? sides().slice().reverse() : sides()} key={(pane) => pane}>
      {(pane, index) => {
        const focused = signal(false);
        return (
          <ResizablePanel
            visible={
              props.visible?.() !== false &&
              !fullscreen() &&
              sidePaneVisible(
                rtl() ? sides().length - 1 - index() : index(),
                sideOverlay() ? 1 : room(),
                preferredSide(),
              )
            }
            size={terminal || sideOverlay() ? undefined : SECOND_WIDTH}
            minSize={terminal ? CENTER_MIN : sideOverlay() ? 0 : SECOND_MIN}
            style={
              sideOverlay()
                ? {
                    ...cardStyle(),
                    position: 'absolute',
                    top: 0,
                    bottom: 0,
                    [rtl() ? 'right' : 'left']: Math.max(
                      0,
                      paneWidth() + 2 * lineWidth() - overlayWidth(),
                    ),
                    width: overlayWidth(),
                    zIndex: 10,
                  }
                : cardStyle()
            }
          >
            <View
              disabled={previewOverlay()}
              accessibilityElementsHidden={previewOverlay()}
              onFocusIn={() => focused.set(true)}
              onFocusOut={() => focused.set(false)}
              style={{
                flex: 1,
                minHeight: 0,
              }}
            >
              {pane().render()}
              <If when={!terminal && focused()}>
                <View
                  style={{
                    position: 'absolute',
                    top: 0,
                    right: 0,
                    bottom: 0,
                    left: 0,
                    pointerEvents: 'none',
                    borderWidth: 1,
                    borderRadius: radius(PAGE_RADIUS),
                    borderColor: C.line,
                  }}
                />
              </If>
            </View>
          </ResizablePanel>
        );
      }}
    </Each>
  );
  const stageWidth = signal(preferredPreviewWidth());
  // NSH scales minima against the previous group width until onLayout after an auto-collapse.
  const previewPanel = () => (
    <ResizablePanel
      visible={preview()}
      size={fullscreen() ? undefined : preferredPreviewWidth()}
      minSize={terminal ? PREVIEW_MIN : SECOND_MIN}
      maxSize={
        terminal || !preview() || fullscreen()
          ? undefined
          : SECOND_MIN + usableWidth() - panesMin() - (browser() ? layout().navigationWidth : 0)
      }
      onResize={({ size }) => {
        if (terminal) terminalWidth.set(size);
        else if (!fullscreen() && preview() && !props.compactPreview?.())
          void sidebarPreferences.stage.set({ width: size });
      }}
      style={{ minHeight: 0, pointerEvents: terminal ? 'auto' : 'none' }}
    >
      {terminal ? (
        <If when={preview()}>{props.preview(preview)}</If>
      ) : (
        <View
          style={{ flex: 1 }}
          onLayout={({ bounds }) => {
            if (!fullscreen() && bounds.size.width > 0) stageWidth.set(bounds.size.width);
          }}
        />
      )}
    </ResizablePanel>
  );
  // Keep an edge in the flex row even while NSH removes the hidden resize panel.
  // Its margins cancel the extra gap, so the edge follows the divider in the same layout pass.
  const stageEdge = () => (
    <View
      disabled={!props.previewShown()}
      accessibilityElementsHidden={!props.previewShown()}
      style={{
        ...(stageInRow()
          ? { width: PANEL_INSET, marginHorizontal: -PANEL_INSET, flexShrink: 0 }
          : {
              position: 'absolute' as const,
              top: 0,
              bottom: 0,
              [rtl() ? 'left' : 'right']: 0,
              transform:
                motionless() || fullscreen()
                  ? []
                  : [
                      {
                        translateX: stageOpacity
                          .sub(1)
                          .mul((rtl() ? 1 : -1) * (floatingWidth() + PANEL_INSET)),
                      },
                    ],
              width: !fullscreen() && props.compactPreview?.() ? overlayWidth() : ('100%' as const),
              zIndex: fullscreen() ? 0 : 11,
            }),
        pointerEvents: props.previewShown() ? 'box-none' : 'none',
        opacity: stageDocked() || motionless() ? stageOpacity : 1,
      }}
    >
      <If when={stageMounted()}>
        <View
          style={{
            ...cardStyle(),
            position: 'absolute',
            top: 0,
            bottom: 0,
            ...(stageInRow()
              ? { [rtl() ? 'right' : 'left']: PANEL_INSET }
              : { [rtl() ? 'left' : 'right']: 0 }),
            width: stageDocked() && !fullscreen() ? stageWidth() : '100%',
          }}
        >
          {props.preview(stageDocked)}
        </View>
      </If>
    </View>
  );
  const panes = () =>
    terminal
      ? panels(primaryPanel, sidePanels, previewPanel)
      : panels(primaryPanel, sidePanels, stageEdge, previewPanel);
  const panesMin = () =>
    centerMin() +
    (fullscreen() ? 0 : (visibleSideCount() + Number(preview())) * (SECOND_MIN + PANEL_INSET)) +
    inset() * (browser() ? 1 : 2);
  const insets = () => safeArea();
  const bottomInset = () => Math.max(insets().bottom, keyboardFrame().height);
  const mode = computed(() =>
    terminal
      ? 'closed'
      : browser()
        ? 'docked'
        : mobileDrawer()
          ? 'menu'
          : hoverPeekShown() || drawer()
            ? 'peek'
            : 'closed',
  );
  const motionless = () => terminal || reduceMotion();
  let pageFrame: ViewRef | undefined;
  const dockDuration = 580;
  let previous = untracked(mode);
  const menu = createAnimatedValue(previous === 'menu' ? 1 : 0);
  const menuSettled = signal(previous === 'menu');
  // NSH reports onResize only on release. Its child gets the live frame throughout the drag.
  const navigationWidth = signal<number | null>(null);
  // Past its limit the edge still follows the hand a little, and springs back when let go.
  const give = signal(0);
  let navigationFrame: ViewRef | undefined;
  const pullEdge = (by: number) => {
    if (motionless()) return;
    if (by === 0) {
      const settle = { type: 'spring', ...motion.toss } as const;
      pageFrame?.animateLayout(settle);
      navigationFrame?.animateLayout(settle);
    }
    give.set(edgeGive(by));
  };
  const presentation = signal(previous);
  const floating = () => presentation() === 'peek';
  const opacity = createAnimatedValue(previous === 'closed' ? 0 : 1);
  const curve = Easing.bezier(0.32, 0.72, 0, 1);
  const paneLayout = () => ({
    docked: browser(),
    fullscreen: fullscreen(),
    preview: props.previewShown(),
    sides: props.sides?.().length ?? 0,
    canDock: layout().canDock,
  });
  let lastLayout = untracked(paneLayout);
  const stageMounted = signal(lastLayout.preview);
  const stageOpacity = createAnimatedValue(lastLayout.preview ? 1 : 0);
  const stageCurve = Easing.bezier(...motion.easeCurve);
  const stageDocked = computed(() => fullscreen() || canDockPreview());
  const stageInRow = () =>
    stageDocked() && !fullscreen() && (!motionless() || props.previewShown());
  effect(() => {
    const from = lastLayout;
    const to = paneLayout();
    lastLayout = to;
    if (terminal) return;
    const toggleStage = from.preview !== to.preview;
    const toggleSidebar = from.docked !== to.docked && from.canDock && to.canDock;
    const direct =
      from.fullscreen !== to.fullscreen || from.sides !== to.sides || !(props.visible?.() ?? true);
    // The fullscreen composer and the primary pane change visibility in the same commit.
    const reduced = motionless();
    const duration = stageDocked()
      ? to.preview
        ? motion.panelEnter
        : motion.panelExit
      : to.preview
        ? motion.sheetEnter
        : motion.sheetExit;
    if (!direct && !reduced && ((toggleStage && stageDocked()) || toggleSidebar)) {
      pageFrame?.animateLayout({
        type: 'bezier',
        bezier: toggleStage ? [...motion.easeCurve] : [0.32, 0.72, 0, 1],
        duration: toggleStage ? duration : dockDuration,
      });
    }
    if (reduced || from.fullscreen !== to.fullscreen || (toggleStage && direct)) {
      stageOpacity.set(to.preview ? 1 : 0);
      stageMounted.set(to.preview);
    } else if (toggleStage) {
      if (to.preview) stageMounted.set(true);
      void stageOpacity
        .timing(to.preview ? 1 : 0, { duration, easing: stageCurve })
        .then(({ finished }) => {
          if (finished && !to.preview && !props.previewShown()) stageMounted.set(false);
        });
    }
  });
  effect(() => {
    const from = previous;
    const to = mode();
    if (from === to) return;
    previous = to;
    const reduced = untracked(motionless);
    const opening = to !== 'closed';
    const compact = untracked(isCompactViewport);
    if (from === 'menu' || to === 'menu') {
      menuSettled.set(false);
      if (!compact) menu.set(0);
      else
        void menu
          .timing(opening ? 1 : 0, { duration: reduced ? 150 : 680, easing: curve })
          .then(({ finished }) => {
            if (finished && to === 'menu') menuSettled.set(true);
          });
    }
    if (to === 'docked' && (!reduced || from === 'peek')) {
      opacity.set(1);
      if (!reduced && untracked(floating)) {
        // Keep the live peek above the moving page until its edge clears the navigation.
        const handoff = setTimeout(() => presentation.set('docked'), dockDuration);
        return () => clearTimeout(handoff);
      }
      presentation.set(to);
      return;
    }
    presentation.set(opening ? to : from);
    const duration = reduced
      ? 150
      : compact
        ? 680
        : to === 'peek'
          ? motion.overlayEnter
          : from === 'peek'
            ? motion.overlayExit
            : dockDuration / 2;
    void opacity.timing(opening ? 1 : 0, { duration, easing: curve }).then(({ finished }) => {
      if (finished && !opening && mode() === 'closed') presentation.set('closed');
    });
  });
  const sidebarPanel = () => (
    <ResizablePanel
      visible={browser()}
      size={Math.max(sidebarMin(), props.sidebarWidth())}
      minSize={sidebarMin()}
      maxSize={Math.max(sidebarMin(), layout().maxSidebar)}
      onResize={({ size }) => props.setSidebarWidth(size)}
      onOverdrag={({ by }) => pullEdge(by)}
      style={{ minHeight: 0, pointerEvents: terminal ? 'auto' : 'none' }}
    >
      {terminal ? (
        <If when={browser()}>{props.navigation(hoverPeekShown)}</If>
      ) : (
        <View
          style={{ flex: 1 }}
          onLayout={({ bounds }) => {
            if (bounds.size.width > 0) navigationWidth.set(bounds.size.width);
          }}
        />
      )}
    </ResizablePanel>
  );
  const pagePanel = () =>
    terminal ? (
      panes()
    ) : (
      <ResizablePanel minSize={panesMin()} style={{ minHeight: 0 }}>
        <View
          ref={(node) => {
            pageFrame = node;
          }}
          onLayout={({ bounds }) => {
            panelWidth.set(bounds.size.width);
            panelHeight.set(bounds.size.height);
          }}
          style={{
            position: 'relative',
            flex: 1,
            minHeight: 0,
            direction: contentDirection(),
            margin: inset(),
            marginTop: panelTopInset(),
            marginStart: browser() ? give() : inset(),
          }}
        >
          <ResizablePanelGroup
            axis="horizontal"
            handleAccessibilityLabel={tr('Resize workspace panels')}
            disabled={covered()}
            handleStyle={{ backgroundColor: 'transparent' }}
            style={{
              ...splitDirection,
              flex: 1,
              minWidth: 0,
              minHeight: 0,
              gap: PANEL_INSET,
            }}
          >
            {panes()}
          </ResizablePanelGroup>
          {floatingCard()}
          <If when={showFloatingComposer()}>
            <View
              style={{
                position: 'absolute',
                left: 24,
                right: 24,
                bottom: 16,
                alignItems: 'center',
                pointerEvents: 'box-none',
              }}
            >
              {props.floatingComposer?.()}
            </View>
          </If>
        </View>
      </ResizablePanel>
    );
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
      <If when={ownTitleBar && !inlineSidebarTitle()}>
        <View
          desktop={windowDrag}
          style={{ position: 'absolute', top: 0, left: 0, right: 0, height: sidebarTitleHeight() }}
        />
      </If>
      <If when={drawer()}>
        <View
          onPress={props.closeDrawer}
          style={{
            position: 'absolute',
            top: 0,
            bottom: 0,
            start: 0,
            end: 0,
            zIndex: 19,
            backgroundColor: C.scrim,
          }}
        />
      </If>
      <If when={presentation() !== 'closed'}>
        <View
          ref={(node) => {
            navigationFrame = node;
          }}
          web={{ element: 'nav' }}
          role="navigation"
          accessibilityLabel={props.navigationLabel ?? tr('Conversations')}
          accessibilityElementsHidden={mode() === 'closed'}
          disabled={mode() === 'closed'}
          onMouseEnter={() => {
            if (hoverPeekShown()) props.sidebarHover?.hoverOverlay(true);
          }}
          onMouseLeave={() => {
            if (hoverPeekShown()) props.sidebarHover?.hoverOverlay(false);
          }}
          style={{
            backgroundColor: C.chrome,
            zIndex: floating() ? 20 : 0,
            opacity,
            transform: motionless()
              ? []
              : isCompactViewport()
                ? [{ scale: menu.mul(0.28).add(0.72) }]
                : floating()
                  ? [{ translateX: opacity.sub(1).mul(isRtlLayout() ? -16 : 16) }]
                  : [],
            position: 'absolute',
            top: 0,
            bottom: bottomInset(),
            start: isRtlLayout() ? insets().right : insets().left,
            width: isCompactViewport()
              ? usableWidth()
              : (navigationWidth() ?? layout().navigationWidth) + give(),
            overflow: 'hidden',
            pointerEvents: mode() === 'closed' ? 'none' : 'auto',
          }}
        >
          <SidebarHoverHoldProvider value={props.sidebarHover?.acquireHold ?? null}>
            {props.navigation(hoverPeekShown)}
          </SidebarHoverHoldProvider>
          <If when={floating()}>
            <View
              style={{
                position: 'absolute',
                top: 0,
                bottom: 0,
                end: 0,
                width: 1,
                backgroundColor: C.lineSoft,
                pointerEvents: 'none',
              }}
            />
          </If>
        </View>
      </If>
      <View
        accessibilityElementsHidden={mobileDrawer()}
        disabled={mobileDrawer()}
        style={{
          flex: 1,
          minWidth: 0,
          minHeight: 0,
          marginTop: terminal || inlineSidebarTitle() ? 0 : sidebarTitleHeight(),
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
            ...splitDirection,
            flex: 1,
            minWidth: 0,
            minHeight: 0,
            gap: GAP,
            pointerEvents: 'box-none',
          }}
        >
          {panels(sidebarPanel, pagePanel)}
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
            {props.navigation(hoverPeekShown)}
          </View>
          <View onPress={props.closeDrawer} style={{ flex: 1, backgroundColor: C.scrim }} />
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
