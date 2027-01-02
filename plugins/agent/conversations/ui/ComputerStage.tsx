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
  computed,
  createAnimatedValue,
  cleanup,
  untracked,
  effect,
  inputAction,
  reduceMotion,
  signal,
  Text,
  View,
  type JSX,
  type ViewStyle,
} from 'nsh';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import {
  Button,
  FONT_SIZES,
  StatusDot,
  resolveFloatingElevation,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveStatusDotColor,
  resolveThemeNominalRadius,
  useResolvedTheme,
  withAlpha,
} from '@maka-agent/ui';
import { errorMessage } from '../../../../products/maka/workbench/app/text';
import type {
  ComputerCorner,
  ComputerStageController,
  ComputerTarget,
} from './computerStageController';
import {
  STAGE_PADDING,
  TOOLBAR_GAP,
  TOOLBAR_HEIGHT,
  TOOLBAR_RESERVE,
  TUCK_TAB_HEIGHT,
  TUCK_TAB_PEEK,
  TUCK_TAB_WIDTH,
  clamp,
  clampExpandedHome,
  cornerForTuckedTab,
  defaultTuckYRatio,
  edgeForCorner,
  expandedContentSize,
  expandedFrontOrigin,
  resolveExpandedPanEnd,
  resolveTuckedPanEnd,
  tuckTabPosition,
  type StageSize,
} from './computerStageGeometry';
import { tr } from '../../../../products/maka/workbench/app/locale';

type Size = StageSize;
export type ComputerStageAttention = 'waiting' | 'error';

const OFFSET_X = 18;
const OFFSET_Y = 14;
const SETTLE_SPRING = { mass: 1, stiffness: 240, damping: 24 } as const;
const TUCK_SPRING = { mass: 1, stiffness: 290, damping: 28 } as const;

export function ComputerStage(props: {
  controller: ComputerStageController;
  frameSize(targetId: string): Size | undefined;
  frameError(targetId: string): string | undefined;
  frameReady(targetId: string): boolean;
  needsAttention?(): boolean;
  viewport: Size;
  renderFrame(target: () => ComputerTarget, selected: () => boolean): JSX.Element;
  onPresent(target: ComputerTarget): void;
}) {
  const theme = () => useResolvedTheme();
  const stage = props.controller;
  const candidates = computed(() => stage.targets().filter((target) => props.frameSize(target.id)));
  const hovered = signal(false);
  const focused = signal(false);
  const presented = signal<string | null>(null);
  const ready = computed(() => candidates().filter((target) => props.frameReady(target.id)));
  // Keep the displayed target until its replacement has pixels, never across retirement.
  effect(() => {
    const targets = ready();
    const selected = stage.selected();
    if (targets.some((target) => target.id === selected)) presented.set(selected);
    else if (!targets.some((target) => target.id === presented()))
      presented.set(targets[0]?.id ?? null);
  });
  const interact = (id: string) => {
    if (presented() !== id) {
      stage.select(id);
      return;
    }
    const target = stage.targets().find((target) => target.id === id);
    if (stage.live() && target && props.frameReady(id) && !props.frameError(id))
      props.onPresent(target);
  };
  const ordered = computed(() => {
    const targets = candidates();
    return [
      ...targets.filter((target) => target.id === presented()),
      ...targets.filter((target) => target.id !== presented()),
    ];
  });
  const layout = computed(() => {
    const count = ordered().length;
    const space = props.viewport;
    const layers = Math.max(0, count - 1);
    const limit = Math.min(
      stage.live() && stage.snapshot()?.mode === 'drive' ? 240 : 480,
      Math.max(240, Math.min(space.width * 0.42, space.height * 0.6)),
      Math.max(1, space.width - 48 - OFFSET_X * layers),
      Math.max(1, space.height - 88 - TOOLBAR_RESERVE - OFFSET_Y * layers),
    );
    const items = new Map<string, Size & { depth: number }>();
    let width = 0;
    let height = 0;
    ordered().forEach((target, depth) => {
      const original = props.frameSize(target.id)!;
      const scale = Math.min(1, limit / original.width, limit / original.height);
      const size = { width: original.width * scale, height: original.height * scale, depth };
      items.set(target.id, size);
      width = Math.max(width, size.width + depth * OFFSET_X);
      height = Math.max(height, size.height + depth * OFFSET_Y);
    });
    return { items, width, height };
  });
  const error = () =>
    stage.fault() !== null
      ? errorMessage(stage.fault())
      : stage
          .targets()
          .map((target) => props.frameError(target.id))
          .find(Boolean);
  const attention = computed<ComputerStageAttention | null>(() => {
    if (error() !== undefined) return 'error';
    if (props.needsAttention?.()) return 'waiting';
    return null;
  });
  const present = () =>
    stage.finished()
      ? stage.hidden() || candidates().length > 0
      : stage.hidden() || candidates().length > 0 || error() !== undefined;
  const expandedContent = computed<Size>(() =>
    expandedContentSize({
      layoutSize: { width: layout().width, height: layout().height },
      viewport: props.viewport,
      hasError: error() !== undefined,
      hasCandidates: candidates().length > 0,
    }),
  );
  const tucked = computed(() => present() && stage.hidden());
  const tuckEdge = computed(() => edgeForCorner(stage.corner()));
  const tuckPeeking = computed(() => tucked() && (hovered() || focused()));
  const tuckVisibleWidth = computed(() =>
    tuckPeeking() ? TUCK_TAB_WIDTH + TUCK_TAB_PEEK : TUCK_TAB_WIDTH,
  );
  const effectiveTuckYRatio = computed(
    () =>
      stage.tuckYRatio() ??
      defaultTuckYRatio(stage.corner(), props.viewport, expandedContent(), TUCK_TAB_HEIGHT),
  );
  const tabPosition = computed(() =>
    tuckTabPosition(tuckEdge(), effectiveTuckYRatio(), props.viewport),
  );
  const expandedHome = (corner: ComputerCorner) =>
    clampExpandedHome(corner, props.viewport, expandedContent());
  const offsetX = createAnimatedValue(0);
  const offsetY = createAnimatedValue(0);
  const left = () => stage.corner().endsWith('left');
  const bottom = () => stage.corner().startsWith('bottom');
  const front = (corner: ComputerCorner) =>
    expandedFrontOrigin({
      corner,
      viewport: props.viewport,
      contentSize: expandedContent(),
      layoutSize: { width: layout().width, height: layout().height },
      frontSize: layout().items.get(presented() ?? ''),
    });
  const settleOffset = (
    velocity?: { x?: number; y?: number },
    spring: { mass: number; stiffness: number; damping: number } = SETTLE_SPRING,
  ) => {
    if (reduceMotion()) {
      offsetX.set(0);
      offsetY.set(0);
      return;
    }
    void offsetX.spring(0, {
      ...spring,
      ...(velocity?.x !== undefined ? { velocity: velocity.x } : {}),
    });
    void offsetY.spring(0, {
      ...spring,
      ...(velocity?.y !== undefined ? { velocity: velocity.y } : {}),
    });
  };
  const tuckFromButton = () => {
    const currentCorner = stage.corner();
    const edge = edgeForCorner(currentCorner);
    const yRatio = defaultTuckYRatio(
      currentCorner,
      props.viewport,
      expandedContent(),
      TUCK_TAB_HEIGHT,
    );
    hovered.set(false);
    focused.set(false);
    stage.tuck({ yRatio });
    if (reduceMotion()) {
      offsetX.set(0);
      offsetY.set(0);
      return;
    }
    offsetX.set(edge === 'left' ? 24 : -24);
    offsetY.set(0);
    settleOffset(undefined, TUCK_SPRING);
  };
  const untuckFromTab = () => {
    const prevTab = tabPosition();
    const edge = tuckEdge();
    const targetCorner = cornerForTuckedTab(edge, effectiveTuckYRatio(), props.viewport);
    hovered.set(false);
    focused.set(false);
    stage.untuck(targetCorner);
    if (reduceMotion()) {
      offsetX.set(0);
      offsetY.set(0);
      return;
    }
    const nextSize = expandedContent();
    const nextHome = expandedHome(stage.corner());
    const slideX = Math.min(nextSize.width * 0.35, 96);
    offsetX.set(edge === 'left' ? -slideX : slideX);
    offsetY.set(
      clamp(prevTab.y + TUCK_TAB_HEIGHT / 2 - (nextHome.y + nextSize.height / 2), -56, 56),
    );
    settleOffset(undefined, TUCK_SPRING);
  };
  cleanup(() => {
    void offsetX.stop();
    void offsetY.stop();
  });
  const controls = () => hovered() || focused() || stage.pinned();
  const toolbarInteractive = () => error() !== undefined || ready().length === 0 || controls();
  const needsHoverBridge = () => !tucked() && !stage.pinned() && hovered();
  const toolbarMaxWidth = () => {
    const innerWidth = Math.max(0, expandedContent().width - STAGE_PADDING * 2);
    if (error() !== undefined || candidates().length === 0) return innerWidth;
    const card = layout().items.get(presented() ?? '');
    return card ? Math.min(innerWidth, Math.max(120, card.width)) : innerWidth;
  };
  const toolbarBridgeStyle = (): ViewStyle => {
    const hasCards = candidates().length > 0;
    const gap = hasCards ? TOOLBAR_GAP : 0;
    return {
      position: 'absolute',
      top: bottom() ? undefined : layout().height,
      bottom: bottom() ? layout().height : undefined,
      left: left() ? 0 : undefined,
      right: left() ? undefined : 0,
      maxWidth: toolbarMaxWidth(),
      paddingTop: bottom() ? 0 : gap,
      paddingBottom: bottom() ? gap : 0,
      zIndex: 6,
      pointerEvents: !toolbarInteractive() ? 'none' : needsHoverBridge() ? 'auto' : 'box-none',
    };
  };
  const multiCardBridgeStyle = (): ViewStyle | null => {
    if (!needsHoverBridge() || candidates().length <= 1) return null;
    const card = layout().items.get(presented() ?? '');
    if (!card || card.height >= layout().height) return null;
    return {
      position: 'absolute',
      top: bottom() ? undefined : card.height,
      bottom: bottom() ? card.height : undefined,
      left: left() ? 0 : undefined,
      right: left() ? undefined : 0,
      width: card.width,
      height: layout().height - card.height,
      zIndex: 0,
      pointerEvents: 'auto',
    };
  };
  const floatingTone = (role: 'text' | 'secondary' | 'accentText' | 'warning' | 'danger') => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    const raw =
      role === 'warning'
        ? t.colors.warning
        : role === 'danger'
          ? t.colors.danger
          : t.surfaces.floating.foregrounds[role];
    return resolveReadableToneAcross(
      raw,
      [
        bg,
        resolveOpaqueLayer(t.surfaces.floating.states.hover, bg),
        resolveOpaqueLayer(t.surfaces.floating.states.press, bg),
      ],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  const tuckAppearance = computed(() => {
    const t = theme();
    const att = attention();
    const floatingBg = t.surfaces.floating.background;
    const hoverBg = resolveOpaqueLayer(t.surfaces.floating.states.hover, floatingBg);
    const pressBg = resolveOpaqueLayer(t.surfaces.floating.states.press, floatingBg);
    const arrowColor = resolveReadableToneAcross(
      t.surfaces.floating.foregrounds.text,
      [floatingBg, hoverBg, pressBg],
      { dark: t.dark, highContrast: t.highContrast },
    );
    if (!att) {
      return {
        backgroundColor: floatingBg,
        hoverBackground: t.surfaces.floating.states.hover,
        borderColor: t.colors.lineSoft,
        arrowColor,
        accentBarColor: null as string | null,
      };
    }
    const semanticTone = att === 'error' ? 'danger' : 'warning';
    const semanticColor = resolveStatusDotColor(t, semanticTone, 'floating');
    const borderColor = withAlpha(semanticColor, t.dark ? 0.25 : 0.22);
    return {
      backgroundColor: floatingBg,
      hoverBackground: t.surfaces.floating.states.hover,
      borderColor,
      arrowColor,
      accentBarColor: semanticColor,
    };
  });
  const tuckTabStyle = computed<ViewStyle>(() => {
    const t = theme();
    const edge = tuckEdge();
    const radius = resolveThemeNominalRadius(t, 12);
    const lw = t.geometry.lineWidth;
    const look = tuckAppearance();
    return {
      position: 'relative',
      width: tuckVisibleWidth(),
      height: TUCK_TAB_HEIGHT,
      minHeight: TUCK_TAB_HEIGHT,
      paddingHorizontal: 0,
      paddingVertical: 10,
      paddingLeft: edge === 'right' ? 2 : 0,
      paddingRight: edge === 'left' ? 2 : 0,
      flexDirection: 'column',
      alignItems: 'center',
      justifyContent: 'center',
      gap: 6,
      backgroundColor: look.backgroundColor,
      borderTopWidth: lw,
      borderBottomWidth: lw,
      borderLeftWidth: edge === 'left' ? 0 : lw,
      borderRightWidth: edge === 'right' ? 0 : lw,
      borderColor: look.borderColor,
      borderTopLeftRadius: edge === 'right' ? radius : 0,
      borderBottomLeftRadius: edge === 'right' ? radius : 0,
      borderTopRightRadius: edge === 'left' ? radius : 0,
      borderBottomRightRadius: edge === 'left' ? radius : 0,
      borderCurve: 'continuous',
      transitionProperty: 'width',
      transitionDuration: reduceMotion() ? 0 : 150,
      transitionTimingFunction: 'ease-out',
      ...(resolveFloatingElevation(t) ? { boxShadow: resolveFloatingElevation(t) } : {}),
    };
  });
  const showTuckDot = computed(() => attention() !== null || stage.live());
  const tuckAccessibilityLabel = () => {
    const att = attention();
    if (att === 'error') return tr('computer.attention_error');
    if (att === 'waiting') return tr('computer.attention_waiting');
    return tr('computer.expand_from_edge');
  };
  const iconButton = (): ViewStyle => ({
    width: 26,
    height: 26,
    minHeight: 26,
    padding: 4,
    flexShrink: 0,
    borderRadius: resolveThemeNominalRadius(theme(), 7),
    borderCurve: 'continuous',
    alignItems: 'center',
    justifyContent: 'center',
  });
  const containerStyle = computed<ViewStyle>(() => {
    if (!present()) {
      return {
        position: 'absolute',
        left: 0,
        top: 0,
        zIndex: 10,
        width: 0,
        height: 0,
        padding: 0,
        pointerEvents: 'box-none',
      };
    }
    if (tucked()) {
      const edge = tuckEdge();
      return {
        position: 'absolute',
        left: edge === 'left' ? 0 : undefined,
        right: edge === 'right' ? 0 : undefined,
        top: tabPosition().y,
        zIndex: 10,
        translate: [offsetX, offsetY],
        width: tuckVisibleWidth(),
        height: TUCK_TAB_HEIGHT,
        padding: 0,
        pointerEvents: 'box-none',
      };
    }
    const size = expandedContent();
    const origin = expandedHome(stage.corner());
    return {
      position: 'absolute',
      left: origin.x,
      top: origin.y,
      zIndex: 10,
      translate: [offsetX, offsetY],
      width: size.width,
      height: size.height,
      padding: STAGE_PADDING,
      pointerEvents: 'box-none',
    };
  });
  return (
    <View
      testID={tucked() ? 'computer-stage-tuck-container' : 'computer-stage-container'}
      accessibilityLabel={tr('computer.title')}
      pan={{ x: offsetX, y: offsetY }}
      onPanEnd={(event) => {
        if (event.cancelled) {
          settleOffset(undefined, tucked() ? TUCK_SPRING : SETTLE_SPRING);
          return;
        }
        const panOffset = { x: event.value?.x ?? 0, y: event.value?.y ?? 0 };
        const translation = event.translation;
        const velocity = event.velocity;

        if (tucked()) {
          const prevTab = tabPosition();
          const edge = tuckEdge();
          const outcome = resolveTuckedPanEnd({
            corner: stage.corner(),
            yRatio: effectiveTuckYRatio(),
            viewport: props.viewport,
            panOffset,
            translation,
            velocity,
          });
          if (outcome.kind === 'untuck') {
            hovered.set(false);
            focused.set(false);
            stage.untuck(outcome.corner);
            const nextSize = expandedContent();
            const nextHome = expandedHome(stage.corner());
            offsetX.set(
              clamp(
                edge === 'left'
                  ? prevTab.x + panOffset.x - nextHome.x
                  : prevTab.x + panOffset.x + TUCK_TAB_WIDTH - (nextHome.x + nextSize.width),
                -120,
                120,
              ),
            );
            offsetY.set(
              clamp(
                prevTab.y + panOffset.y + TUCK_TAB_HEIGHT / 2 - (nextHome.y + nextSize.height / 2),
                -72,
                72,
              ),
            );
            settleOffset(
              { x: clamp(velocity.x, -900, 900), y: clamp(velocity.y, -900, 900) },
              TUCK_SPRING,
            );
            return;
          }
          stage.corner.set(outcome.corner);
          stage.setTuckYRatio(outcome.yRatio);
          const nextTab = tuckTabPosition(edge, outcome.yRatio, props.viewport);
          offsetX.set(panOffset.x);
          offsetY.set(prevTab.y + panOffset.y - nextTab.y);
          settleOffset(
            { x: clamp(velocity.x, -600, 600), y: clamp(velocity.y, -600, 600) },
            TUCK_SPRING,
          );
          return;
        }

        const prevCorner = stage.corner();
        const prevSize = expandedContent();
        const prevHome = expandedHome(prevCorner);
        const prevFront = front(prevCorner);
        const outcome = resolveExpandedPanEnd({
          corner: prevCorner,
          viewport: props.viewport,
          contentSize: prevSize,
          panOffset,
          translation,
          velocity,
        });
        if (outcome.kind === 'tuck') {
          const releaseCenterY = prevHome.y + panOffset.y + prevSize.height / 2;
          hovered.set(false);
          focused.set(false);
          stage.tuck({ corner: outcome.corner, yRatio: outcome.yRatio });
          const nextTab = tuckTabPosition(outcome.edge, outcome.yRatio, props.viewport);
          offsetX.set(outcome.edge === 'left' ? -TUCK_TAB_WIDTH * 0.65 : TUCK_TAB_WIDTH * 0.65);
          offsetY.set(clamp(releaseCenterY - (nextTab.y + TUCK_TAB_HEIGHT / 2), -48, 48));
          settleOffset(
            {
              x: clamp(velocity.x * 0.25, -450, 450),
              y: clamp(velocity.y * 0.25, -450, 450),
            },
            TUCK_SPRING,
          );
          return;
        }

        stage.corner.set(outcome.corner);
        const nextFront = front(stage.corner());
        offsetX.set(panOffset.x + prevFront.x - nextFront.x);
        offsetY.set(panOffset.y + prevFront.y - nextFront.y);
        settleOffset(
          { x: clamp(velocity.x, -1200, 1200), y: clamp(velocity.y, -1200, 1200) },
          SETTLE_SPRING,
        );
      }}
      style={containerStyle()}
    >
      <If when={present()}>
        <View
          onMouseEnter={() => hovered.set(true)}
          onMouseLeave={() => hovered.set(false)}
          onFocus={() => focused.set(true)}
          onBlur={() => focused.set(false)}
          style={{
            flexGrow: 1,
            maxWidth: '100%',
            position: 'relative',
            pointerEvents: 'box-none',
          }}
        >
          <If when={tucked()}>
            <Button
              testID="computer-stage-tuck-handle"
              emphasis="bare"
              accessibilityLabel={tuckAccessibilityLabel()}
              tooltip={tuckAccessibilityLabel()}
              tooltipPlacement={tuckEdge() === 'left' ? 'right' : 'left'}
              onPress={inputAction(untuckFromTab, null)}
              hitSlop={{
                top: 10,
                bottom: 10,
                left: tuckEdge() === 'right' ? 14 : 0,
                right: tuckEdge() === 'left' ? 14 : 0,
              }}
              style={tuckTabStyle()}
              hoverStyle={{ backgroundColor: tuckAppearance().hoverBackground }}
              activeStyle={{ opacity: 0.85 }}
              focusStyle={resolveFocusRingStyle(theme())}
            >
              <If when={tuckAppearance().accentBarColor !== null}>
                <View
                  style={{
                    position: 'absolute',
                    top: 14,
                    bottom: 14,
                    left: tuckEdge() === 'left' ? 0 : undefined,
                    right: tuckEdge() === 'right' ? 0 : undefined,
                    width: 2.5,
                    borderRadius: 1.5,
                    backgroundColor: tuckAppearance().accentBarColor ?? 'transparent',
                    pointerEvents: 'none',
                  }}
                />
              </If>
              <If when={showTuckDot()}>
                <StatusDot
                  testID="computer-stage-tuck-dot"
                  surface="floating"
                  tone={
                    attention() === 'error'
                      ? 'danger'
                      : attention() === 'waiting'
                        ? 'warning'
                        : 'accent'
                  }
                />
              </If>
              <Icon
                name={tuckEdge() === 'left' ? 'right' : 'back'}
                size={15}
                color={tuckAppearance().arrowColor}
              />
            </Button>
          </If>
          <If when={!tucked() && candidates().length > 0}>
            <View
              style={{
                width: layout().width,
                height: layout().height,
                position: 'absolute',
                top: bottom() ? undefined : 0,
                bottom: bottom() ? 0 : undefined,
                left: left() ? 0 : undefined,
                right: left() ? undefined : 0,
                pointerEvents: 'box-none',
              }}
            >
              <If when={multiCardBridgeStyle() !== null}>
                <View style={multiCardBridgeStyle()!} />
              </If>
              <Each
                of={stage.targets()}
                key={(target) => JSON.stringify([target.id, target.revision])}
              >
                {(target) => {
                  const size = () => layout().items.get(target().id);
                  const selected = () => presented() === target().id;
                  const laidOut = signal(false);
                  let entranceFrame: number | undefined;
                  const startEntrance = () => {
                    if (laidOut() || entranceFrame !== undefined) return;
                    // Layout may run within the initial commit; keep its blur style for one frame.
                    entranceFrame = requestAnimationFrame(() => laidOut.set(true));
                  };
                  const visible = () =>
                    (reduceMotion() || laidOut()) &&
                    presented() !== null &&
                    props.frameReady(target().id);
                  const scale = createAnimatedValue(0.72);
                  effect(() => {
                    if (visible()) {
                      if (reduceMotion()) scale.set(1);
                      else void scale.spring(1, { mass: 1, stiffness: 185, damping: 18 });
                    } else scale.set(0.72);
                  });
                  cleanup(() => {
                    cancelAnimationFrame(entranceFrame);
                    void scale.stop();
                  });
                  return (
                    <If when={size() !== undefined}>
                      <Button
                        testID={selected() ? 'computer-stage-front-card' : undefined}
                        emphasis="bare"
                        accessibilityLabel={target().title}
                        onLayout={startEntrance}
                        onPress={inputAction(interact, target().id)}
                        style={{
                          position: 'absolute',
                          top: bottom() ? undefined : (size()?.depth ?? 0) * OFFSET_Y,
                          bottom: bottom() ? (size()?.depth ?? 0) * OFFSET_Y : undefined,
                          left: left() ? (size()?.depth ?? 0) * OFFSET_X : undefined,
                          right: left() ? undefined : (size()?.depth ?? 0) * OFFSET_X,
                          width: size()?.width,
                          height: size()?.height,
                          zIndex: 5 - (size()?.depth ?? 0),
                          opacity: visible() ? 1 : 0,
                          pointerEvents: visible() ? 'auto' : 'none',
                          transformOrigin: stage.corner(),
                          transform: [{ scale }],
                          padding: 0,
                          alignItems: 'stretch',
                          overflow: 'hidden',
                          backgroundColor: theme().colors.background,
                          borderWidth: theme().geometry.lineWidth,
                          borderColor: theme().colors.lineSoft,
                          borderRadius: resolveThemeNominalRadius(theme(), 14),
                          borderCurve: 'continuous',
                          ...(theme().terminal || theme().geometry.elevation === 'flat'
                            ? {}
                            : {
                                boxShadow:
                                  resolveFloatingElevation(theme()) ??
                                  `0 6px 20px ${theme().colors.shadow}`,
                              }),
                          transitionProperty: 'opacity',
                          transitionDuration: reduceMotion() ? 0 : 200,
                          transitionTimingFunction: 'ease-out',
                        }}
                        hoverStyle={{ opacity: 0.96 }}
                        activeStyle={{ opacity: 0.88 }}
                        focusStyle={resolveFocusRingStyle(theme())}
                      >
                        <View
                          style={{
                            flexGrow: 1,
                            overflow: 'hidden',
                            filter: visible() || reduceMotion() ? 'blur(0px)' : 'blur(18px)',
                            transitionProperty: 'filter',
                            transitionDuration: reduceMotion() ? 0 : 280,
                            transitionTimingFunction: 'ease-out',
                          }}
                        >
                          {untracked(() => props.renderFrame(target, selected))}
                        </View>
                      </Button>
                    </If>
                  );
                }}
              </Each>
            </View>
          </If>
          <If when={!tucked() && (!stage.finished() || ready().length > 0)}>
            <View testID="computer-stage-toolbar-bridge" style={toolbarBridgeStyle()}>
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 2,
                  maxWidth: '100%',
                  minHeight: TOOLBAR_HEIGHT,
                  padding: 3,
                  paddingLeft: presented() !== null ? 8 : 3,
                  borderRadius: resolveThemeNominalRadius(theme(), 10),
                  borderCurve: 'continuous',
                  // It floats over the conversation, so it is drawn as what floats is.
                  backgroundColor: theme().surfaces.floating.background,
                  borderWidth: theme().geometry.lineWidth,
                  borderColor: theme().colors.lineSoft,
                  ...(resolveFloatingElevation(theme())
                    ? { boxShadow: resolveFloatingElevation(theme()) }
                    : {}),
                  opacity: toolbarInteractive() ? 1 : 0,
                  transitionProperty: 'opacity',
                  transitionDuration: reduceMotion() ? 0 : 150,
                  justifyContent: 'flex-end',
                  pointerEvents: toolbarInteractive() ? 'auto' : 'none',
                }}
              >
                <If when={!stage.finished() && (ready().length === 0 || error())}>
                  <View
                    style={{
                      flexShrink: 1,
                      minWidth: 0,
                      gap: 4,
                      paddingHorizontal: 6,
                      paddingVertical: 4,
                    }}
                  >
                    <Text
                      style={{
                        fontSize: FONT_SIZES.caption,
                        color: error() ? floatingTone('warning') : floatingTone('secondary'),
                        numberOfLines: 1,
                        textOverflow: 'ellipsis',
                      }}
                    >
                      {tr(
                        error()
                          ? 'computer.live_view_unavailable'
                          : 'computer.waiting_for_live_frame',
                      )}
                    </Text>
                    <If when={error()}>
                      <Text
                        style={{
                          fontSize: FONT_SIZES.micro,
                          color: resolveReadableToneForeground(
                            theme().surfaces.floating.foregrounds.secondary,
                            theme().surfaces.floating.background,
                            theme(),
                          ),
                          numberOfLines: 2,
                          textOverflow: 'ellipsis',
                        }}
                      >
                        {error()}
                      </Text>
                    </If>
                  </View>
                </If>
                <If when={!stage.finished() && error()}>
                  <Button
                    testID="computer-stage-retry-button"
                    emphasis="quiet"
                    accessibilityLabel={tr('computer.retry_live_view')}
                    onPress={stage.retry}
                    style={iconButton()}
                    focusStyle={resolveFocusRingStyle(theme())}
                  >
                    <Icon name="refresh" size={14} color={floatingTone('secondary')} />
                  </Button>
                </If>
                <If when={presented() !== null}>
                  <Text
                    style={{
                      fontSize: FONT_SIZES.micro,
                      color: floatingTone('secondary'),
                      maxWidth: 160,
                      minWidth: 0,
                      flexShrink: 1,
                      paddingRight: 4,
                      numberOfLines: 1,
                      textOverflow: 'ellipsis',
                    }}
                  >
                    {stage.targets().find((target) => target.id === presented())?.title}
                  </Text>
                  <If when={stage.live()}>
                    <Button
                      emphasis="quiet"
                      accessibilityLabel={tr(
                        stage.pinned() ? 'computer.unpin_target' : 'computer.pin_target',
                      )}
                      tooltip={tr(stage.pinned() ? 'computer.unpin_target' : 'computer.pin_target')}
                      onPress={inputAction(stage.togglePin, null)}
                      style={iconButton()}
                      focusStyle={resolveFocusRingStyle(theme())}
                    >
                      <Icon
                        name="pin"
                        size={14}
                        color={
                          stage.pinned() ? floatingTone('accentText') : floatingTone('secondary')
                        }
                      />
                    </Button>
                    <If when={!stage.following()}>
                      <Button
                        emphasis="quiet"
                        accessibilityLabel={tr('computer.follow_agent')}
                        tooltip={tr('computer.follow_agent')}
                        onPress={inputAction(stage.follow, null)}
                        style={iconButton()}
                        focusStyle={resolveFocusRingStyle(theme())}
                      >
                        <Icon name="play" size={14} color={floatingTone('secondary')} />
                      </Button>
                    </If>
                  </If>
                </If>
                <Button
                  testID="computer-stage-tuck-button"
                  emphasis="quiet"
                  accessibilityLabel={tr('computer.tuck_to_edge')}
                  tooltip={tr('computer.tuck_to_edge')}
                  onPress={inputAction(tuckFromButton, null)}
                  style={iconButton()}
                  focusStyle={resolveFocusRingStyle(theme())}
                >
                  <Icon
                    name={left() ? 'sidebarCollapse' : 'panelRightClose'}
                    size={14}
                    color={floatingTone('secondary')}
                  />
                </Button>
              </View>
            </View>
          </If>
        </View>
      </If>
    </View>
  );
}
