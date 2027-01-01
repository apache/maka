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
  resolveFloatingElevation,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import { errorMessage } from '../../../../products/maka/workbench/app/text';
import type {
  ComputerCorner,
  ComputerStageController,
  ComputerTarget,
} from './computerStageController';
import { tr } from '../../../../products/maka/workbench/app/locale';

type Size = { width: number; height: number };
const OFFSET_X = 18;
const OFFSET_Y = 14;

export function ComputerStage(props: {
  controller: ComputerStageController;
  frameSize(targetId: string): Size | undefined;
  frameError(targetId: string): string | undefined;
  frameReady(targetId: string): boolean;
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
      Math.max(1, space.height - 88 - OFFSET_Y * layers),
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
  const present = () =>
    stage.finished()
      ? stage.hidden() || candidates().length > 0
      : stage.hidden() || candidates().length > 0 || error() !== undefined;
  const content = computed(() =>
    !present()
      ? { width: 0, height: 0 }
      : {
          width: (stage.hidden() ? 128 : Math.max(layout().width, error() ? 320 : 128)) + 32,
          height: stage.hidden()
            ? 72
            : layout().height + 32 + (error() ? 80 : candidates().length === 0 ? 40 : 0),
        },
  );
  const offsetX = createAnimatedValue(0);
  const offsetY = createAnimatedValue(0);
  const left = () => stage.corner().endsWith('left');
  const bottom = () => stage.corner().startsWith('bottom');
  const home = (corner: ComputerCorner) => ({
    x: corner.endsWith('left') ? 8 : props.viewport.width - content().width - 8,
    y: corner.startsWith('bottom') ? props.viewport.height - content().height - 8 : 8,
  });
  const front = (corner: ComputerCorner) => {
    const origin = home(corner);
    const size = layout().items.get(presented() ?? '');
    return {
      x: origin.x + (size && !corner.endsWith('left') ? layout().width - size.width : 0),
      y: origin.y + (size && corner.startsWith('bottom') ? layout().height - size.height : 0),
    };
  };
  const returnHome = () => {
    if (reduceMotion()) {
      offsetX.set(0);
      offsetY.set(0);
    } else {
      void offsetX.spring(0, { mass: 1, stiffness: 185, damping: 18 });
      void offsetY.spring(0, { mass: 1, stiffness: 185, damping: 18 });
    }
  };
  cleanup(() => {
    void offsetX.stop();
    void offsetY.stop();
  });
  const controls = () => hovered() || focused() || stage.pinned();
  const toolbarPosition = () => {
    if (stage.hidden()) return { top: 0, right: 8 };
    if (error() || candidates().length === 0) return { top: layout().height + 8, right: 8 };
    const card = layout().items.get(presented() ?? '');
    if (!card) return { top: 8, right: 8 };
    const { width, height } = layout();
    return {
      top: (bottom() ? height - card.height : 0) + 8,
      right: content().width - 32 - (left() ? card.width : width) + 8,
      maxWidth: Math.max(0, card.width - 16),
    };
  };
  const floatingTone = (role: 'secondary' | 'accentText' | 'warning') => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    const raw = role === 'warning' ? t.colors.warning : t.surfaces.floating.foregrounds[role];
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
  const iconButton = (): ViewStyle => ({
    width: 28,
    height: 28,
    minHeight: 28,
    padding: 5,
    borderRadius: resolveThemeNominalRadius(theme(), 7),
    alignItems: 'center',
    justifyContent: 'center',
  });
  return (
    <View
      accessibilityLabel={tr('computer.title')}
      pan={{ x: offsetX, y: offsetY }}
      onPanEnd={(event) => {
        if (event.cancelled) {
          returnHome();
          return;
        }
        const previous = home(stage.corner());
        const previousFront = front(stage.corner());
        const { x, y } = event.value as { x: number; y: number };
        const toLeft = previous.x + x + content().width / 2 < props.viewport.width / 2;
        const toBottom = previous.y + y + content().height / 2 > props.viewport.height / 2;
        stage.corner.set(
          toBottom ? (toLeft ? 'bottom left' : 'bottom right') : toLeft ? 'top left' : 'top right',
        );
        const next = front(stage.corner());
        offsetX.set(x + previousFront.x - next.x);
        offsetY.set(y + previousFront.y - next.y);
        returnHome();
      }}
      style={{
        position: 'absolute',
        top: bottom() ? undefined : 8,
        bottom: bottom() ? 8 : undefined,
        left: left() ? 8 : undefined,
        right: left() ? undefined : 8,
        zIndex: 10,
        translate: [offsetX, offsetY],
        width: content().width,
        height: content().height,
        padding: present() ? 16 : 0,
        pointerEvents: 'box-none',
      }}
    >
      <If when={present()}>
        <View
          onMouseEnter={() => hovered.set(true)}
          onMouseLeave={() => hovered.set(false)}
          onFocus={() => focused.set(true)}
          onBlur={() => focused.set(false)}
          style={{
            maxWidth: '100%',
            pointerEvents: 'box-none',
          }}
        >
          <If when={!stage.hidden() && candidates().length > 0}>
            <View
              style={{
                width: layout().width,
                height: layout().height,
                position: 'relative',
                pointerEvents: 'box-none',
              }}
            >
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
                          backgroundColor: theme().colors.background,
                          borderRadius: resolveThemeNominalRadius(theme(), 16),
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
                        hoverStyle={{ opacity: 0.95 }}
                        activeStyle={{ opacity: 0.85 }}
                        focusStyle={resolveFocusRingStyle(theme())}
                      >
                        <View
                          style={{
                            flexGrow: 1,
                            borderRadius: resolveThemeNominalRadius(theme(), 16),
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
          <If when={stage.finished() && stage.hidden()}>
            <Button
              emphasis="bare"
              accessibilityLabel={tr('Preview')}
              onPress={inputAction(stage.toggleHidden, null)}
              style={{
                position: 'absolute',
                top: 0,
                right: 8,
                flexDirection: 'row',
                alignItems: 'center',
                gap: 6,
                paddingHorizontal: 12,
                height: 34,
                minHeight: 34,
                borderRadius: resolveThemeNominalRadius(theme(), 17),
                backgroundColor: theme().surfaces.floating.background,
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.lineSoft,
                ...(resolveFloatingElevation(theme())
                  ? { boxShadow: resolveFloatingElevation(theme()) }
                  : {}),
              }}
              hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
              activeStyle={{ opacity: 0.8 }}
              focusStyle={resolveFocusRingStyle(theme())}
            >
              <Icon name="check" size={14} color={floatingTone('accentText')} />
              <Text style={{ fontSize: FONT_SIZES.caption, color: floatingTone('secondary') }}>
                {tr('computer.title')}
              </Text>
              <Icon name="expand" size={14} color={floatingTone('secondary')} />
            </Button>
          </If>
          <If when={!stage.finished() || (!stage.hidden() && ready().length > 0)}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 2,
                flexWrap: 'wrap',
                position: 'absolute',
                ...toolbarPosition(),
                zIndex: 6,
                padding: 4,
                borderRadius: resolveThemeNominalRadius(theme(), 10),
                // It floats over the conversation, so it is drawn as what floats is.
                backgroundColor: theme().surfaces.floating.background,
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.lineSoft,
                ...(resolveFloatingElevation(theme())
                  ? { boxShadow: resolveFloatingElevation(theme()) }
                  : {}),
                opacity: stage.hidden() || error() || ready().length === 0 || controls() ? 1 : 0,
                transitionProperty: 'opacity',
                transitionDuration: reduceMotion() ? 0 : 150,
                justifyContent: 'flex-end',
                pointerEvents:
                  stage.hidden() || error() || ready().length === 0 || controls() ? 'auto' : 'none',
              }}
            >
              <If when={!stage.finished() && (stage.hidden() || ready().length === 0 || error())}>
                <View
                  style={{
                    maxWidth: 300,
                    gap: 4,
                    padding: 8,
                  }}
                >
                  <Text
                    style={{
                      fontSize: FONT_SIZES.caption,
                      color: error() ? floatingTone('warning') : floatingTone('secondary'),
                    }}
                  >
                    {tr(
                      stage.hidden()
                        ? 'computer.title'
                        : error()
                          ? 'computer.live_view_unavailable'
                          : 'computer.waiting_for_live_frame',
                    )}
                  </Text>
                  <If when={!stage.hidden() && error()}>
                    <Text
                      style={{
                        fontSize: FONT_SIZES.micro,
                        color: resolveReadableToneForeground(
                          theme().surfaces.floating.foregrounds.secondary,
                          theme().surfaces.floating.background,
                          theme(),
                        ),
                        numberOfLines: 3,
                      }}
                    >
                      {error()}
                    </Text>
                  </If>
                </View>
              </If>
              <If when={!stage.finished() && !stage.hidden() && error()}>
                <Button
                  emphasis="quiet"
                  accessibilityLabel={tr('computer.retry_live_view')}
                  onPress={stage.retry}
                  style={iconButton()}
                  focusStyle={resolveFocusRingStyle(theme())}
                >
                  <Icon name="refresh" size={14} color={floatingTone('secondary')} />
                </Button>
              </If>
              <If when={!stage.hidden() && presented() !== null}>
                <Text
                  style={{
                    fontSize: FONT_SIZES.micro,
                    color: floatingTone('secondary'),
                    maxWidth: 120,
                    flexShrink: 1,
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
                emphasis="quiet"
                accessibilityLabel={tr(
                  stage.finished()
                    ? 'Collapse'
                    : stage.hidden()
                      ? 'computer.show_live_view'
                      : 'computer.hide_live_view',
                )}
                onPress={inputAction(stage.toggleHidden, null)}
                style={iconButton()}
                focusStyle={resolveFocusRingStyle(theme())}
              >
                <Icon
                  name={stage.hidden() ? 'expand' : 'close'}
                  size={14}
                  color={floatingTone('secondary')}
                />
              </Button>
            </View>
          </If>
        </View>
      </If>
    </View>
  );
}
