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
  createAnimatedValue,
  effect,
  Image,
  inputAction,
  keymap,
  platform,
  signal,
  Text,
  untracked,
  View,
} from 'nsh';
import type { FileActions } from './fileActions';
import { fileActionItems } from './FileActionMenu';
import { useHost } from './host';
import type { PinchEvent, PressEvent, ViewRef, WheelEvent } from 'nsh';
import { controlsLeft, controlsRight, ownTitleBar, windowTitleBarHeight } from './chrome';
import { dialogMotionProps, WindowDialog } from './ModalDialog';
import { Icon } from './Icon';
import { tr } from './locale';
import { createText } from './text';
import { resolvePendingGalleryStep } from './bodyImageGalleryCore';
import {
  Button,
  C,
  captionTextStyle,
  controlFocusStyle,
  controlHoverStyle,
  controlStyle,
  defaultColors,
  isDark,
  radius,
  textTooltip,
  PILL,
} from './ui';

export type ViewerImage = GalleryImage & { uri: string; width: number; height: number };
export type ResolvedGalleryImage = {
  uri: string;
  actions?: FileActions;
  dispose?: () => void;
};
/** An image the viewer can page to; one without a size is measured when shown. */
export type GalleryImage = {
  /** Stable identity when the same URI appears more than once; falls back to `uri`. */
  id?: string;
  uri?: string;
  title: string;
  width?: number;
  height?: number;
  actions?: FileActions;
  resolve?: () => Promise<ResolvedGalleryImage>;
};
export type OpenImageViewer = (image: ViewerImage, restoreFocus: () => boolean) => void;

export function galleryImageKey(image: GalleryImage): string {
  return image.id ?? image.uri ?? '';
}
type ImageControl = 'fit' | 'actual' | 'in' | 'out';

const ZOOM_STEP = 1.25;
const MIN_ZOOM_FLOOR = 0.1;
const MAX_ZOOM_CEIL = 12;
const KEY_PAN_STEP = 32;

// The viewer is dark in every appearance, so its controls take the dark colors.
const DARK = defaultColors(true);
const darkControlStyle = () =>
  ({
    ...controlStyle(),
    height: 36,
    borderRadius: radius(PILL),
    alignItems: 'center',
  }) as const;
const darkHoverStyle = { backgroundColor: DARK.line };
const darkActiveStyle = { backgroundColor: DARK.pressed };
const darkFocusStyle = { backgroundColor: DARK.line, borderColor: DARK.accent };

// The mounted resource owns this URI and its original selector. This viewer
// changes presentation only; it never reads a path or retains another byte store.
export function ImageViewerButton(props: { image: ViewerImage; open: OpenImageViewer }) {
  const { actions, ...image } = props.image;
  let alive = true;
  let button: ViewRef | undefined;
  cleanup(() => {
    alive = false;
  });
  const show = (selected: ViewerImage) => {
    if (!alive || selected.uri !== image.uri) return;
    const original = button;
    props.open({ ...selected, actions }, () => {
      if (!alive || !original || button !== original) return false;
      original.focus();
      return true;
    });
  };
  return (
    <Button
      ref={(node) => {
        button = node;
      }}
      accessibilityLabel={tr('Open image full screen')}
      tooltip={textTooltip(() => tr('Open full screen'))}
      onPress={inputAction(show, image)}
      style={{ ...controlStyle(), width: 32, paddingHorizontal: 8, alignItems: 'center' }}
      focusStyle={controlFocusStyle()}
    >
      <Icon name="expand" color={C.secondary} />
    </Button>
  );
}

type ImageSize = { width: number; height: number };

function createImageCanvas(
  image: () => GalleryImage,
  options: {
    inline?: boolean;
    loaded?(size: ImageSize, resolvedUri?: string): void;
    failed(message: string): void;
  },
) {
  // A replaced list may drop a size the first list carried; the loaded one is kept.
  const measured = signal<{ key: string; width: number; height: number } | null>(null);
  const resolvedActions = signal<{ key: string; actions?: FileActions } | null>(null);
  const size = () => {
    const current = image();
    const key = galleryImageKey(current);
    if (current.width !== undefined && current.height !== undefined)
      return { width: current.width, height: current.height };
    const known = measured();
    return known?.key === key ? { width: known.width, height: known.height } : null;
  };
  const actions = () => {
    const current = image();
    if (current.actions) return current.actions;
    const known = resolvedActions();
    return known?.key === galleryImageKey(current) ? known.actions : undefined;
  };
  const viewport = signal({ width: 0, height: 0 });
  const scale = createAnimatedValue(1);
  const x = createAnimatedValue(0);
  const y = createAnimatedValue(0);
  const zoomPercent = signal(100);
  let currentScale = 1;
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const fit = () => {
    const area = viewport();
    const shown = size();
    if (!shown || area.width <= 0 || area.height <= 0 || shown.width <= 0 || shown.height <= 0)
      return 1;
    return Math.min(area.width / shown.width, area.height / shown.height);
  };
  const minScale = () => Math.min(MIN_ZOOM_FLOOR, fit() * 0.5);
  const maxScale = () => Math.max(MAX_ZOOM_CEIL, fit() * 8);
  const clampScale = (value: number) => Math.min(maxScale(), Math.max(minScale(), value));
  const reset = (zoom: number) => {
    const next = clampScale(zoom);
    currentScale = next;
    zoomPercent.set(Math.round(next * 100));
    scale.set(next);
    x.set(0);
    y.set(0);
  };
  const zoomBy = (factor: number, anchor?: { x: number; y: number }) => {
    if (!alive || !Number.isFinite(factor) || factor <= 0) return;
    const previous = currentScale;
    const next = clampScale(previous * factor);
    const applied = next / previous;
    if (!Number.isFinite(applied) || Math.abs(applied - 1) < 1e-4) return;
    currentScale = next;
    zoomPercent.set(Math.round(next * 100));
    scale.adjust(applied, 0);
    if (anchor) {
      const size = viewport();
      const offsetX = anchor.x - size.width / 2;
      const offsetY = anchor.y - size.height / 2;
      x.adjust(applied, offsetX * (1 - applied));
      y.adjust(applied, offsetY * (1 - applied));
    } else {
      x.adjust(applied, 0);
      y.adjust(applied, 0);
    }
  };
  const control = (target: { key: string; kind: ImageControl }) => {
    if (!alive || target.key !== galleryImageKey(image())) return;
    if (target.kind === 'fit' || target.kind === 'actual') {
      reset(target.kind === 'fit' ? fit() : 1);
    } else {
      zoomBy(target.kind === 'in' ? ZOOM_STEP : 1 / ZOOM_STEP);
    }
  };
  const initialScale = () => (options.inline ? fit() : Math.min(1, fit()));
  const move = (dx: number, dy: number) => {
    if (!alive) return;
    x.adjust(1, dx);
    y.adjust(1, dy);
  };
  const handleWheel = (event: WheelEvent) => {
    if (!alive) return;
    const zoomWheel =
      options.inline ||
      event.deltaMode === 'lines' ||
      event.modifiers.control ||
      event.modifiers.platform;
    if (zoomWheel) {
      if (event.delta.y === 0) return;
      const step = event.deltaMode === 'lines' ? 0.075 : 0.008;
      const exponent = Math.max(-0.5, Math.min(0.5, -event.delta.y * step));
      zoomBy(Math.exp(exponent), event.position);
      return;
    }
    if (event.delta.x !== 0) x.adjust(1, -event.delta.x);
    if (event.delta.y !== 0) y.adjust(1, -event.delta.y);
  };
  const handlePinch = (event: PinchEvent) => {
    if (!alive || event.delta === 0) return;
    const factor = 1 + event.delta;
    if (factor > 0) zoomBy(factor, event.position);
  };
  const handlePinchEnd = ({ scale: gestureScale }: { scale: number }) => {
    if (!alive || !Number.isFinite(gestureScale) || gestureScale <= 0) return;
    const raw = currentScale * gestureScale;
    const clamped = clampScale(raw);
    currentScale = clamped;
    zoomPercent.set(Math.round(clamped * 100));
    const correction = clamped / raw;
    if (Number.isFinite(correction) && Math.abs(correction - 1) > 1e-4) {
      scale.adjust(correction, 0);
    }
  };
  const handleViewportPress = (event?: PressEvent) => {
    if (!alive || event?.clickCount !== 2) return;
    const initial = initialScale();
    if (currentScale > initial * 1.05) {
      reset(initial);
    } else {
      const target = initial < 0.98 ? 1 : 2;
      zoomBy(target / currentScale, event.position);
    }
  };
  const Canvas = () => (
    <View
      accessibilityLabel={tr('Image viewport')}
      focusable={false}
      pan={{ x, y }}
      pinch={{ scale }}
      onWheel={handleWheel}
      onPinchEnd={handlePinchEnd}
      onPress={handleViewportPress}
      onLayout={({ bounds: event }) => {
        const previous = viewport();
        if (previous.width === event.size.width && previous.height === event.size.height) return;
        viewport.set(event.size);
        reset(initialScale());
      }}
      style={{
        flex: 1,
        minWidth: 0,
        minHeight: 0,
        overflow: 'hidden',
        alignItems: 'center',
        justifyContent: 'center',
        cursor: 'grab',
      }}
    >
      {/* Trackpad pinches belong to onPinch alone; touchscreen pinches still reach the outer native binding. */}
      <View
        onPinch={handlePinch}
        style={{
          flex: 1,
          alignSelf: 'stretch',
          minWidth: 0,
          minHeight: 0,
          alignItems: 'center',
          justifyContent: 'center',
        }}
      >
        <If when={viewport().width > 0 && viewport().height > 0}>
          <Each of={[image()]} key={(item) => galleryImageKey(item)}>
            {(item) => {
              const initial = item();
              const itemKey = galleryImageKey(initial);
              const isHostAssetUri = (uri: string) =>
                uri.startsWith('asset:/tool-image/') ||
                uri.startsWith('asset:/attachment-image/') ||
                uri.startsWith('asset:/remote-image/');
              const host =
                initial.resolve !== undefined ||
                (initial.uri !== undefined && isHostAssetUri(initial.uri))
                  ? useHost()
                  : null;
              const resolveAsset = (uri: string) =>
                host && typeof host.resolveImageUri === 'function' && isHostAssetUri(uri)
                  ? host.resolveImageUri(uri)
                  : Promise.resolve(uri);
              const directUri =
                initial.uri !== undefined &&
                !(host && typeof host.resolveImageUri === 'function' && isHostAssetUri(initial.uri))
                  ? initial.uri
                  : null;
              const resolved = signal<string | null>(directUri);
              let itemAlive = true;
              let disposeResolved: (() => void) | undefined;
              cleanup(() => {
                itemAlive = false;
                disposeResolved?.();
                disposeResolved = undefined;
              });
              if (directUri === null) {
                let started = false;
                effect(() => {
                  if (started) return;
                  started = true;
                  const task: Promise<ResolvedGalleryImage> =
                    initial.uri !== undefined
                      ? resolveAsset(initial.uri).then((uri) => ({ uri }))
                      : initial.resolve
                        ? initial.resolve().then(async (result) => {
                            try {
                              return {
                                uri: await resolveAsset(result.uri),
                                actions: result.actions,
                                dispose: result.dispose,
                              };
                            } catch (reason) {
                              result.dispose?.();
                              throw reason;
                            }
                          })
                        : Promise.reject(new Error(tr('Image unavailable')));
                  void task
                    .then((next) => {
                      if (itemAlive && alive && galleryImageKey(image()) === itemKey) {
                        disposeResolved = next.dispose;
                        if (next.actions)
                          resolvedActions.set({ key: itemKey, actions: next.actions });
                        resolved.set(next.uri);
                      } else {
                        next.dispose?.();
                      }
                    })
                    .catch((reason) => {
                      if (itemAlive && alive && galleryImageKey(image()) === itemKey) {
                        options.failed(reason instanceof Error ? reason.message : String(reason));
                      }
                    });
                });
              }
              return (
                <If when={resolved() !== null}>
                  <Image
                    src={resolved()!}
                    role="image"
                    accessibilityLabel={item().title}
                    onLoad={({ size: dimensions }) => {
                      if (!alive || galleryImageKey(image()) !== itemKey) return;
                      const unknown = !size();
                      measured.set({ key: itemKey, ...dimensions });
                      if (unknown) reset(initialScale());
                      options.loaded?.(dimensions, resolved() ?? initial.uri);
                    }}
                    onError={(reason) => {
                      if (alive && galleryImageKey(image()) === itemKey)
                        options.failed(reason.message);
                    }}
                    style={[
                      {
                        // An unmeasured image loads unseen at one point, then takes its own size.
                        width: size()?.width ?? 1,
                        height: size()?.height ?? 1,
                        opacity: size() ? 1 : 0,
                        flexShrink: 0,
                        transform: [{ translateX: x }, { translateY: y }, { scale }],
                      },
                      { pointerEvents: 'none', objectFit: 'contain' },
                    ]}
                  />
                </If>
              );
            }}
          </Each>
        </If>
      </View>
    </View>
  );
  return {
    Canvas,
    control,
    move,
    size,
    actions,
    zoomPercent,
    resetFit: () => reset(initialScale()),
  };
}

export function PreviewImageCanvas(props: {
  uri: string;
  title: string;
  onLoad(size: ImageSize, resolvedUri?: string): void;
  onError(message: string): void;
}) {
  const { Canvas } = createImageCanvas(() => ({ uri: props.uri, title: props.title }), {
    inline: true,
    loaded: props.onLoad,
    failed: props.onError,
  });
  return <Canvas />;
}

/**
 * A list given as a function may be replaced while it is shown; the viewer
 * stays on the image it shows, by gallery key (`id ?? uri`).
 */
export function ImageViewer(props: {
  images: readonly GalleryImage[] | (() => readonly GalleryImage[]);
  /** The gallery key (`id` or `uri`) shown first; the first image when absent. */
  start?: string;
  canLoadMore?: (edge: 'start' | 'end') => boolean;
  onBoundary?: (edge: 'start' | 'end') => void;
  close(): void;
}) {
  const given = props.images;
  const images = typeof given === 'function' ? given : () => given;
  const fallbackImage: GalleryImage = { id: '', uri: '', title: '' };
  const initialFirst = images()[0];
  const current = signal(props.start ?? (initialFirst ? galleryImageKey(initialFirst) : ''));
  const index = () => {
    const list = images();
    const target = current();
    const found = list.findIndex((item) => galleryImageKey(item) === target);
    return found >= 0 ? found : 0;
  };
  const image = () => images()[index()] ?? fallbackImage;
  const error = createText();
  let alive = true;
  let closeButton: ViewRef | undefined;
  const pendingStep = signal<-1 | 1 | null>(null);
  effect(() => {
    if (alive && images().length === 0) props.close();
  });
  const { Canvas, control, move, size, actions, zoomPercent, resetFit } = createImageCanvas(image, {
    failed: error.set,
  });
  const selectImage = (nextKey: string) => {
    pendingStep.set(null);
    error.set('');
    current.set(nextKey);
    if (size()) resetFit();
  };
  effect(() => {
    const step = pendingStep();
    if (!alive || step === null) return;
    const list = images();
    const edge = step < 0 ? 'start' : 'end';
    const more = Boolean(props.canLoadMore?.(edge));
    const nextKey = resolvePendingGalleryStep(list.map(galleryImageKey), current(), step);
    if (nextKey !== null) {
      selectImage(nextKey);
    } else if (!more) {
      pendingStep.set(null);
    }
  });
  const go = (step: -1 | 1) => {
    if (!alive) return;
    const next = images()[index() + step];
    if (!next) {
      const edge = step < 0 ? 'start' : 'end';
      if (props.canLoadMore?.(edge)) {
        pendingStep.set(step);
        props.onBoundary?.(edge);
      }
      return;
    }
    selectImage(galleryImageKey(next));
  };
  const open = signal(true);
  const dismiss = () => {
    if (platform.idiom === 'terminal') {
      props.close();
      return;
    }
    if (untracked(open)) open.set(false);
  };
  // Own the window's zoom/pan/dismiss keys while the full-screen modal is open, even after dragging the canvas.
  // Bind both modified and plain zoom keys because desktop menu bars may claim mod+plus/minus/0.
  const unbind = keymap.bind(
    {
      escape: dismiss,
      'mod+plus': () => control({ key: galleryImageKey(image()), kind: 'in' }),
      'mod+shift+plus': () => control({ key: galleryImageKey(image()), kind: 'in' }),
      plus: () => control({ key: galleryImageKey(image()), kind: 'in' }),
      'shift+plus': () => control({ key: galleryImageKey(image()), kind: 'in' }),
      'mod+minus': () => control({ key: galleryImageKey(image()), kind: 'out' }),
      minus: () => control({ key: galleryImageKey(image()), kind: 'out' }),
      'mod+0': () => control({ key: galleryImageKey(image()), kind: 'fit' }),
      '0': () => control({ key: galleryImageKey(image()), kind: 'fit' }),
      'mod+1': () => control({ key: galleryImageKey(image()), kind: 'actual' }),
      '1': () => control({ key: galleryImageKey(image()), kind: 'actual' }),
      // With several images the arrows page through them; dragging still pans.
      left: () =>
        images().length > 1 || Boolean(props.canLoadMore?.('start'))
          ? go(-1)
          : move(KEY_PAN_STEP, 0),
      right: () =>
        images().length > 1 || Boolean(props.canLoadMore?.('end')) ? go(1) : move(-KEY_PAN_STEP, 0),
      up: () => move(0, KEY_PAN_STEP),
      down: () => move(0, -KEY_PAN_STEP),
    },
    { when: 'always', repeat: true },
  );
  cleanup(() => {
    alive = false;
    unbind();
  });
  const headerStyle = () =>
    ({
      position: 'absolute',
      flexDirection: 'row',
      gap: 16,
      alignItems: 'center',
      pointerEvents: 'box-none',
      ...(ownTitleBar
        ? {
            top: 0,
            left: 0,
            right: 0,
            minHeight: windowTitleBarHeight(),
            paddingTop: 6,
            paddingBottom: 6,
            paddingLeft: 16 + controlsLeft(true),
            paddingRight: 16 + controlsRight(true),
          }
        : { top: 16, left: 16, right: 16 }),
    }) as const;
  return (
    <WindowDialog
      open={open()}
      {...dialogMotionProps()}
      onOpen={() => {
        if (alive) closeButton?.focus();
      }}
      onOpenChange={({ open: next }) => {
        if (!next) dismiss();
      }}
      onClose={props.close}
      backdropStyle={
        platform.idiom === 'terminal' ? undefined : { backgroundColor: DARK.background }
      }
      style={{ flex: 1 }}
    >
      <View
        accessibilityLabel={tr('Full screen image viewer')}
        style={{
          flex: 1,
          minWidth: 0,
          minHeight: 0,
          ...(platform.idiom === 'terminal' ? { backgroundColor: DARK.background } : {}),
        }}
      >
        <Canvas />
        {/* Light mode on Windows/Linux draws dark window caption glyphs in the top-right corner; back them with chrome fill so they remain visible over the dark viewer. */}
        <If when={ownTitleBar && !isDark() && controlsRight(true) > 0}>
          <View
            style={[
              {
                position: 'absolute',
                top: 0,
                right: 0,
                width: controlsRight(true),
                height: windowTitleBarHeight(),
                backgroundColor: C.chrome,
                borderBottomLeftRadius: radius(8),
              },
              { pointerEvents: 'none' },
            ]}
          />
        </If>
        <View style={headerStyle()}>
          <View style={[{ flex: 1, gap: 4 }, { pointerEvents: 'none' }]}>
            <Text style={[{ ...captionTextStyle, color: DARK.text }, { numberOfLines: 1 }]}>
              {image().title}
            </Text>
            <Text style={{ ...captionTextStyle, color: DARK.muted }}>
              {[
                ...(images().length > 1 ? [`${index() + 1} / ${images().length}`] : []),
                ...(size()
                  ? [`${size()!.width} × ${size()!.height}`, `${zoomPercent()}%`]
                  : error()
                    ? []
                    : [tr('Loading image…')]),
              ].join(' · ')}
            </Text>
            <If when={error()}>
              <Text style={{ ...captionTextStyle, color: DARK.danger }}>{error()}</Text>
            </If>
          </View>
          <Each of={fileActionItems(actions()).reverse()} key={(item) => item.id}>
            {(item) => (
              <Button
                accessibilityLabel={item().label}
                tooltip={textTooltip(() => item().label)}
                onPress={() => item().onSelect()}
                style={{
                  ...darkControlStyle(),
                  width: 36,
                  paddingHorizontal: 10,
                  backgroundColor: DARK.raised,
                }}
                hoverStyle={darkHoverStyle}
                activeStyle={darkActiveStyle}
                focusStyle={darkFocusStyle}
              >
                <Icon name={item().icon} color={DARK.text} />
              </Button>
            )}
          </Each>
          <Button
            ref={(node) => {
              closeButton = node;
            }}
            accessibilityLabel={tr('Close full screen image')}
            tooltip={textTooltip(() => tr('Close · Esc'))}
            onPress={dismiss}
            style={{
              ...darkControlStyle(),
              width: 36,
              paddingHorizontal: 10,
              backgroundColor: DARK.raised,
            }}
            hoverStyle={darkHoverStyle}
            activeStyle={darkActiveStyle}
            focusStyle={darkFocusStyle}
          >
            <Icon name="close" color={DARK.text} />
          </Button>
        </View>
        <Each
          of={[
            { step: -1 as const, edge: { left: 16 }, icon: 'back' as const },
            { step: 1 as const, edge: { right: 16 }, icon: 'right' as const },
          ]}
          key={(item) => item.step}
        >
          {(item) => (
            <If
              when={
                images()[index() + item().step] !== undefined ||
                Boolean(props.canLoadMore?.(item().step < 0 ? 'start' : 'end'))
              }
            >
              <View
                style={[
                  {
                    position: 'absolute',
                    top: 0,
                    bottom: 0,
                    ...item().edge,
                    justifyContent: 'center',
                  },
                  { pointerEvents: 'box-none' },
                ]}
              >
                <Button
                  accessibilityLabel={item().step < 0 ? tr('Previous image') : tr('Next image')}
                  tooltip={textTooltip(() =>
                    item().step < 0 ? tr('Previous image · ←') : tr('Next image · →'),
                  )}
                  onPress={inputAction(go, item().step)}
                  style={{
                    ...darkControlStyle(),
                    width: 36,
                    paddingHorizontal: 10,
                    backgroundColor: DARK.raised,
                  }}
                  hoverStyle={darkHoverStyle}
                  activeStyle={darkActiveStyle}
                  focusStyle={darkFocusStyle}
                >
                  <Icon name={item().icon} color={DARK.text} />
                </Button>
              </View>
            </If>
          )}
        </Each>
        <View
          style={[
            { position: 'absolute', left: 16, right: 16, bottom: 16, alignItems: 'center' },
            { pointerEvents: 'box-none' },
          ]}
        >
          <View
            style={{
              maxWidth: '100%',
              flexDirection: 'row',
              flexWrap: 'wrap',
              justifyContent: 'center',
              gap: 4,
              padding: 4,
              borderRadius: radius(24),
              backgroundColor: DARK.raised,
            }}
          >
            <Each
              of={[
                {
                  kind: 'fit' as const,
                  label: () => tr('Fit image to window'),
                  caption: (): string => tr('Fit'),
                },
                {
                  kind: 'actual' as const,
                  label: () => tr('Show image at actual size'),
                  caption: (): string => '100%',
                },
                {
                  kind: 'out' as const,
                  label: () => tr('Zoom image out'),
                  caption: (): string => '−',
                },
                {
                  kind: 'in' as const,
                  label: () => tr('Zoom image in'),
                  caption: (): string => '+',
                },
              ]}
              key={(item) => item.kind}
            >
              {(item) => (
                <Button
                  accessibilityLabel={item().label()}
                  tooltip={textTooltip(() => item().label())}
                  onPress={inputAction(control, {
                    key: galleryImageKey(image()),
                    kind: item().kind,
                  })}
                  style={{ ...darkControlStyle(), minWidth: 36, paddingHorizontal: 12 }}
                  hoverStyle={darkHoverStyle}
                  activeStyle={darkActiveStyle}
                  focusStyle={darkFocusStyle}
                >
                  <Text style={{ ...captionTextStyle, color: DARK.text }}>{item().caption()}</Text>
                </Button>
              )}
            </Each>
          </View>
        </View>
      </View>
    </WindowDialog>
  );
}
