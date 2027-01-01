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
  type Signal,
  Text,
  untracked,
  View,
} from 'nsh';
import type { FileActions } from './fileActions';
import { fileActionItems } from './FileActionMenu';
import { useOptionalHost } from './host';
import { toast } from './toastStore';
import type { PinchEvent, PressEvent, ViewRef, WheelEvent } from 'nsh';
import { controlsLeft, controlsRight, ownTitleBar, windowTitleBarHeight } from './chrome';
import { dialogMotionProps, WindowDialog } from './ModalDialog';
import { Icon } from './Icon';
import { tr } from './locale';
import { createText, errorText, renderText } from './text';
import {
  fitImageScale,
  inlineFitViewport,
  inlineFrameBorderWidth,
  inlineInitialScale,
  nextInlineZoomKind,
  withAssetRetryAttempt,
} from './stage/imagePreviewCore';
import {
  Button,
  defaultPaletteColors,
  FONT_SIZES,
  lookRadius,
  PILL,
  resolveButtonRecipe,
  resolveControlFocusStyle,
  resolveControlStyle,
  Tooltip,
  useResolvedTheme,
} from '@maka-agent/ui';

export type ResolvedGalleryImage = {
  uri: string;
  actions?: FileActions;
  dispose?(): void;
};
export type GalleryImageResolveSignal = {
  readonly cancelled: boolean;
  onCancel(listener: () => void): void;
};

/** An image the viewer can page to; one without a URI or size resolves and measures when shown. */
export type GalleryImage = {
  id?: string;
  uri?: string;
  version?: string;
  resolve?(signal?: GalleryImageResolveSignal): Promise<ResolvedGalleryImage>;
  title: string;
  hostname?: string;
  externalUrl?: string;
  openExternal?: () => Promise<void>;
  width?: number;
  height?: number;
  actions?: FileActions;
};
export type ViewerImage = GalleryImage & { uri: string; width: number; height: number };

export function galleryImageKey(image: Pick<GalleryImage, 'id' | 'uri'>): string {
  return image.id ?? image.uri ?? '';
}

export function galleryResourceKey(image: Pick<GalleryImage, 'id' | 'uri' | 'version'>): string {
  return `${galleryImageKey(image)}\0${image.uri ?? ''}\0${image.version ?? ''}`;
}
export type OpenImageViewer = (image: GalleryImage, restoreFocus: () => boolean) => void;
type ImageControl = 'fit' | 'actual' | 'in' | 'out';

const ZOOM_STEP = 1.25;
const MIN_ZOOM_FLOOR = 0.1;
const MAX_ZOOM_CEIL = 12;
const KEY_PAN_STEP = 32;
// Monotonic across viewer instances so reopening a failed image never reuses a cached #retry=<n> URI.
let nextRetryToken = 0;

// The viewer is dark in every appearance, so its controls take the dark colors.
const DARK = defaultPaletteColors(true);
const darkControlStyle = (theme: ReturnType<typeof useResolvedTheme>) =>
  ({
    ...resolveControlStyle(theme, {
      touch: platform.idiom === 'phone' || platform.idiom === 'pad',
    }),
    height: 36,
    borderRadius: theme.terminal ? 0 : lookRadius(theme.look, PILL),
    alignItems: 'center',
  }) as const;
const darkHoverStyle = { backgroundColor: DARK.line };
const darkActiveStyle = { backgroundColor: DARK.pressed };
const darkFocusStyle = { backgroundColor: DARK.line, borderColor: DARK.accent };

// The mounted resource owns this URI and its original selector. This viewer
// changes presentation only; it never reads a path or retains another byte store.
export function ImageViewerButton(props: { image: ViewerImage; open: OpenImageViewer }) {
  const theme = () => useResolvedTheme();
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
      emphasis="quiet"
      ref={(node) => {
        button = node;
      }}
      accessibilityLabel={tr('Open image full screen')}
      tooltip={<Tooltip content={tr('Open full screen')} />}
      onPress={inputAction(show, image)}
      style={{
        ...resolveControlStyle(theme(), {
          touch: platform.idiom === 'phone' || platform.idiom === 'pad',
        }),
        width: 32,
        paddingHorizontal: 8,
        alignItems: 'center',
      }}
      focusStyle={resolveControlFocusStyle(theme())}
    >
      <Icon name="expand" color={resolveButtonRecipe(theme(), { emphasis: 'quiet' }).iconColor} />
    </Button>
  );
}

type ImageSize = { width: number; height: number };

export function createImageCanvas(
  image: () => GalleryImage,
  options: {
    inline?: boolean;
    attempt?: () => number;
    loaded?(size: ImageSize, resolvedUri?: string): void;
    resolved?(key: string, resolved: ResolvedGalleryImage): void;
    failed(message: string): void;
  },
) {
  // A replaced list may drop a size the first list carried; the loaded one is kept per resource version.
  const measured = signal<{ resourceKey: string; width: number; height: number } | null>(null);
  const size = () => {
    const current = image();
    const { width, height } = current;
    if (width !== undefined && height !== undefined) return { width, height };
    const known = measured();
    return known?.resourceKey === galleryResourceKey(current)
      ? { width: known.width, height: known.height }
      : null;
  };
  const viewport = signal({ width: 0, height: 0 });
  const scale = createAnimatedValue(1);
  const x = createAnimatedValue(0);
  const y = createAnimatedValue(0);
  const currentScale = signal(1);
  const zoomPercent = () => Math.round(currentScale() * 100);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const fit = () =>
    fitImageScale(options.inline ? inlineFitViewport(viewport()) : viewport(), size());
  const initialScale = () =>
    options.inline ? inlineInitialScale(viewport(), size()) : Math.min(1, fit());
  const minScale = () => Math.min(MIN_ZOOM_FLOOR, fit() * 0.5);
  const maxScale = () => Math.max(MAX_ZOOM_CEIL, fit() * 8);
  const clampScale = (value: number) => Math.min(maxScale(), Math.max(minScale(), value));
  const reset = (zoom: number) => {
    const next = clampScale(zoom);
    currentScale.set(next);
    scale.set(next);
    x.set(0);
    y.set(0);
  };
  const zoomBy = (factor: number, anchor?: { x: number; y: number }) => {
    if (!alive || !Number.isFinite(factor) || factor <= 0) return;
    const previous = currentScale();
    const next = clampScale(previous * factor);
    const applied = next / previous;
    if (!Number.isFinite(applied) || Math.abs(applied - 1) < 1e-4) return;
    currentScale.set(next);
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
  const control = (target: { uri?: string; key?: string; kind: ImageControl }) => {
    const targetKey = target.key ?? target.uri ?? '';
    if (!alive || targetKey !== galleryImageKey(image())) return;
    if (target.kind === 'fit' || target.kind === 'actual') {
      reset(target.kind === 'fit' ? (options.inline ? initialScale() : fit()) : 1);
    } else {
      zoomBy(target.kind === 'in' ? ZOOM_STEP : 1 / ZOOM_STEP);
    }
  };
  const nextToggleKind = () => nextInlineZoomKind(currentScale(), initialScale());
  const toggleZoom = () =>
    control({
      key: galleryImageKey(image()),
      kind: nextToggleKind(),
    });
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
    const raw = currentScale() * gestureScale;
    const clamped = clampScale(raw);
    currentScale.set(clamped);
    const correction = clamped / raw;
    if (Number.isFinite(correction) && Math.abs(correction - 1) > 1e-4) {
      scale.adjust(correction, 0);
    }
  };
  const handleViewportPress = (event?: PressEvent) => {
    if (!alive || event?.clickCount !== 2) return;
    const initial = initialScale();
    if (currentScale() > initial * 1.05) {
      reset(initial);
    } else {
      const target = initial < 0.98 ? 1 : 2;
      zoomBy(target / currentScale(), event.position);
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
        ...(options.inline
          ? {
              backgroundColor: useResolvedTheme().surfaces.group.background,
              borderRadius: useResolvedTheme().terminal
                ? 0
                : lookRadius(useResolvedTheme().look, 8),
            }
          : {}),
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
          {/* NSH <Each> tracks `of`, not `key`, so `attempt` must be read in `of` for retry remounts. */}
          <Each
            of={[{ image: image(), attempt: options.attempt?.() ?? 0 }]}
            key={(entry) => `${galleryResourceKey(entry.image)}\0${entry.attempt}`}
          >
            {(entry) => {
              const snapshot = entry().image;
              const attempt = entry().attempt;
              const originalResourceKey = galleryResourceKey(snapshot);
              const originalUri = snapshot.uri ?? null;
              const requestUri =
                originalUri !== null ? withAssetRetryAttempt(originalUri, attempt) : null;
              const isHostAsset =
                originalUri !== null &&
                (originalUri.startsWith('asset:/tool-image/') ||
                  originalUri.startsWith('asset:/attachment-image/') ||
                  originalUri.startsWith('asset:/remote-image/'));
              const host = isHostAsset ? useOptionalHost() : null;
              const needsHostResolve =
                requestUri !== null && host !== null && typeof host.resolveImageUri === 'function';
              const needsLazyResolve =
                originalUri === null && typeof snapshot.resolve === 'function';
              const resolved = signal<string | null>(
                needsHostResolve || needsLazyResolve ? null : requestUri,
              );
              let itemAlive = true;
              let disposeResolved: (() => void) | undefined;
              const cancelListeners = new Set<() => void>();
              const resolveSignal: GalleryImageResolveSignal = {
                get cancelled() {
                  return !itemAlive || !alive;
                },
                onCancel(listener: () => void) {
                  if (!itemAlive || !alive) {
                    listener();
                    return;
                  }
                  cancelListeners.add(listener);
                },
              };
              cleanup(() => {
                itemAlive = false;
                for (const listener of cancelListeners) listener();
                cancelListeners.clear();
                disposeResolved?.();
                disposeResolved = undefined;
              });
              if (needsHostResolve && requestUri !== null) {
                untracked(() => {
                  void host.resolveImageUri!(requestUri)
                    .then((next) => {
                      if (
                        itemAlive &&
                        alive &&
                        galleryResourceKey(untracked(image)) === originalResourceKey
                      ) {
                        resolved.set(next);
                      }
                    })
                    .catch((reason) => {
                      if (
                        itemAlive &&
                        alive &&
                        galleryResourceKey(untracked(image)) === originalResourceKey
                      ) {
                        options.failed(reason instanceof Error ? reason.message : String(reason));
                      }
                    });
                });
              } else if (needsLazyResolve && snapshot.resolve) {
                untracked(() => {
                  void snapshot.resolve!(resolveSignal)
                    .then((next) => {
                      if (
                        !itemAlive ||
                        !alive ||
                        galleryResourceKey(untracked(image)) !== originalResourceKey
                      ) {
                        next.dispose?.();
                        return;
                      }
                      disposeResolved = next.dispose;
                      options.resolved?.(originalResourceKey, next);
                      resolved.set(withAssetRetryAttempt(next.uri, attempt));
                    })
                    .catch((reason) => {
                      if (
                        itemAlive &&
                        alive &&
                        galleryResourceKey(untracked(image)) === originalResourceKey
                      ) {
                        options.failed(reason instanceof Error ? reason.message : String(reason));
                      }
                    });
                });
              }
              return (
                <If when={resolved() !== null}>
                  <View
                    style={[
                      {
                        opacity: size() ? 1 : 0,
                        flexShrink: 0,
                        transform: [{ translateX: x }, { translateY: y }, { scale }],
                        ...(options.inline && size()
                          ? {
                              borderWidth: inlineFrameBorderWidth(currentScale(), minScale()),
                              borderColor: useResolvedTheme().colors.lineSoft,
                            }
                          : {}),
                      },
                      { pointerEvents: 'none' },
                    ]}
                  >
                    <Image
                      src={resolved()!}
                      role="image"
                      accessibilityLabel={entry().image.title}
                      onLoad={({ size: dimensions }) => {
                        if (!alive || galleryResourceKey(image()) !== originalResourceKey) return;
                        const unknown = !size();
                        measured.set({ resourceKey: originalResourceKey, ...dimensions });
                        if (unknown) reset(initialScale());
                        options.loaded?.(dimensions, resolved() ?? originalUri ?? undefined);
                      }}
                      onError={(reason) => {
                        if (alive && galleryResourceKey(image()) === originalResourceKey) {
                          options.failed(reason.message);
                        }
                      }}
                      style={[
                        {
                          // An unmeasured image loads unseen at one point, then takes its own size.
                          width: size()?.width ?? 1,
                          height: size()?.height ?? 1,
                          flexShrink: 0,
                        },
                        { pointerEvents: 'none', objectFit: 'contain' },
                      ]}
                    />
                  </View>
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
    zoomPercent,
    nextToggleKind,
    toggleZoom,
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
  selection?: Signal<string>;
  onDismiss?(): void;
  close(): void;
}) {
  const given = props.images;
  const images = typeof given === 'function' ? given : () => given;
  const fallbackImage: GalleryImage = { id: '', uri: '', title: '' };
  const initialFirst = images()[0];
  const current =
    props.selection ?? signal(props.start ?? (initialFirst ? galleryImageKey(initialFirst) : ''));
  const index = () => {
    const list = images();
    if (list.length === 0) return 0;
    const found = list.findIndex((item) => galleryImageKey(item) === current());
    return found >= 0 ? found : 0;
  };
  const image = () => images()[index()] ?? fallbackImage;
  const resolvedActions = signal<{ resourceKey: string; actions?: FileActions } | null>(null);
  const actions = () => {
    const item = image();
    if (item.actions) return item.actions;
    const resolved = resolvedActions();
    return resolved?.resourceKey === galleryResourceKey(item) ? resolved.actions : undefined;
  };
  const host = useOptionalHost();
  const error = createText();
  const retryTokens = signal<ReadonlyMap<string, number>>(new Map());
  const attempt = () => retryTokens().get(galleryResourceKey(image())) ?? 0;
  const retry = () => {
    const key = galleryResourceKey(untracked(image));
    error.set('');
    const next = new Map(untracked(retryTokens));
    next.set(key, ++nextRetryToken);
    retryTokens.set(next);
  };
  const openExternal = (): (() => void) | undefined => {
    const item = image();
    if (item.openExternal) {
      const action = item.openExternal;
      return () => {
        void action().catch((reason) => {
          toast.show({
            id: 'image-viewer.open-browser',
            tone: 'danger',
            message: renderText(errorText(reason, 'Could not open link in browser.')),
          });
        });
      };
    }
    if (item.externalUrl && host) {
      const url = item.externalUrl;
      return () => {
        void host.openBrowser(url).catch((reason) => {
          toast.show({
            id: 'image-viewer.open-browser',
            tone: 'danger',
            message: renderText(errorText(reason, 'Could not open link in browser.')),
          });
        });
      };
    }
    return undefined;
  };
  let alive = true;
  let closeButton: ViewRef | undefined;
  const { Canvas, control, move, size, zoomPercent, resetFit } = createImageCanvas(image, {
    attempt,
    resolved(resourceKey, next) {
      if (alive) resolvedActions.set({ resourceKey, actions: next.actions });
    },
    failed: error.set,
  });
  const open = signal(true);
  let dismissed = false;
  const notifyDismiss = () => {
    if (dismissed) return;
    dismissed = true;
    props.onDismiss?.();
  };
  const dismiss = () => {
    notifyDismiss();
    if (platform.idiom === 'terminal') {
      props.close();
      return;
    }
    if (untracked(open)) open.set(false);
  };
  let lastValidIndex = untracked(index);
  let lastResourceKey = untracked(() => galleryResourceKey(image()));
  // Reconcile dynamic gallery mutations (e.g. deleted or edited messages): clamp removed
  // selections to an adjacent image with reset view state, or dismiss when emptied.
  effect(() => {
    const list = images();
    if (list.length === 0) {
      untracked(dismiss);
      return;
    }
    const target = current();
    const found = list.findIndex((item) => galleryImageKey(item) === target);
    if (found < 0) {
      const fallbackIndex = Math.max(0, Math.min(lastValidIndex, list.length - 1));
      const replacement = list[fallbackIndex]!;
      const nextKey = galleryImageKey(replacement);
      const nextResource = galleryResourceKey(replacement);
      lastValidIndex = fallbackIndex;
      lastResourceKey = nextResource;
      untracked(() => {
        error.set('');
        current.set(nextKey);
        resetFit();
      });
      return;
    }
    lastValidIndex = found;
    const nextResource = galleryResourceKey(list[found]!);
    if (nextResource !== lastResourceKey) {
      lastResourceKey = nextResource;
      untracked(() => {
        error.set('');
        resetFit();
      });
    }
  });
  const go = (step: -1 | 1) => {
    const next = images()[index() + step];
    if (!alive || !next) return;
    error.set('');
    const nextKey = galleryImageKey(next);
    lastResourceKey = galleryResourceKey(next);
    current.set(nextKey);
    resetFit();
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
      left: () => (images().length > 1 ? go(-1) : move(KEY_PAN_STEP, 0)),
      right: () => (images().length > 1 ? go(1) : move(-KEY_PAN_STEP, 0)),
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
      onClose={() => {
        notifyDismiss();
        props.close();
      }}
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
        <If when={error()}>
          <View
            style={[
              {
                position: 'absolute',
                top: 0,
                left: 0,
                right: 0,
                bottom: 0,
                alignItems: 'center',
                justifyContent: 'center',
                padding: 24,
              },
              { pointerEvents: 'box-none' },
            ]}
          >
            <View
              style={{
                maxWidth: 420,
                padding: 16,
                gap: 12,
                alignItems: 'center',
                borderRadius: useResolvedTheme().terminal
                  ? 0
                  : lookRadius(useResolvedTheme().look, 12),
                backgroundColor: DARK.raised,
              }}
            >
              <Text
                style={{
                  fontSize: FONT_SIZES.secondary,
                  lineHeight: useResolvedTheme().terminal ? 16 : 20,
                  color: DARK.danger,
                  textAlign: 'center',
                }}
              >
                {error()}
              </Text>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <Button
                  emphasis="bare"
                  accessibilityLabel={tr('Retry image')}
                  onPress={retry}
                  style={{
                    ...darkControlStyle(useResolvedTheme()),
                    paddingHorizontal: 12,
                    backgroundColor: DARK.background,
                  }}
                  hoverStyle={darkHoverStyle}
                  activeStyle={darkActiveStyle}
                  focusStyle={darkFocusStyle}
                >
                  <Text
                    style={{
                      fontSize: FONT_SIZES.secondary,
                      lineHeight: useResolvedTheme().terminal ? 16 : 20,
                      color: DARK.text,
                    }}
                  >
                    {tr('Retry image')}
                  </Text>
                </Button>
                <If when={Boolean(openExternal())}>
                  <Button
                    emphasis="bare"
                    accessibilityLabel={tr('Open in browser')}
                    onPress={() => openExternal()?.()}
                    style={{
                      ...darkControlStyle(useResolvedTheme()),
                      paddingHorizontal: 12,
                      backgroundColor: DARK.background,
                    }}
                    hoverStyle={darkHoverStyle}
                    activeStyle={darkActiveStyle}
                    focusStyle={darkFocusStyle}
                  >
                    <Text
                      style={{
                        fontSize: FONT_SIZES.secondary,
                        lineHeight: useResolvedTheme().terminal ? 16 : 20,
                        color: DARK.text,
                      }}
                    >
                      {tr('Open in browser')}
                    </Text>
                  </Button>
                </If>
              </View>
            </View>
          </View>
        </If>
        {/* Light mode on Windows/Linux draws dark window caption glyphs in the top-right corner; back them with chrome fill so they remain visible over the dark viewer. */}
        <If when={ownTitleBar && !useResolvedTheme().dark && controlsRight(true) > 0}>
          <View
            style={[
              {
                position: 'absolute',
                top: 0,
                right: 0,
                width: controlsRight(true),
                height: windowTitleBarHeight(),
                backgroundColor: useResolvedTheme().surfaces.canvas.background,
                borderBottomLeftRadius: useResolvedTheme().terminal
                  ? 0
                  : lookRadius(useResolvedTheme().look, 8),
              },
              { pointerEvents: 'none' },
            ]}
          />
        </If>
        <View style={headerStyle()}>
          <View style={[{ flex: 1, gap: 4 }, { pointerEvents: 'none' }]}>
            <Text
              style={[
                {
                  fontSize: FONT_SIZES.secondary,
                  lineHeight: useResolvedTheme().terminal ? 16 : 20,
                  color: DARK.text,
                },
                { numberOfLines: 1 },
              ]}
            >
              {image().title}
            </Text>
            <Text
              style={{
                fontSize: FONT_SIZES.secondary,
                lineHeight: useResolvedTheme().terminal ? 16 : 20,
                color: DARK.muted,
              }}
            >
              {[
                ...(images().length > 1 ? [`${index() + 1} / ${images().length}`] : []),
                ...(image().hostname ? [image().hostname!] : []),
                ...(size()
                  ? [`${size()!.width} × ${size()!.height}`, `${zoomPercent()}%`]
                  : error()
                    ? []
                    : [tr('Loading image…')]),
              ].join(' · ')}
            </Text>
          </View>
          <If when={Boolean(openExternal())}>
            <Button
              emphasis="bare"
              accessibilityLabel={tr('Open in browser')}
              tooltip={<Tooltip content={tr('Open in browser')} />}
              onPress={() => openExternal()?.()}
              style={{
                ...darkControlStyle(useResolvedTheme()),
                width: 36,
                paddingHorizontal: 10,
                backgroundColor: DARK.raised,
              }}
              hoverStyle={darkHoverStyle}
              activeStyle={darkActiveStyle}
              focusStyle={darkFocusStyle}
            >
              <Icon name="arrow" color={DARK.text} />
            </Button>
          </If>
          <Each of={fileActionItems(actions()).reverse()} key={(item) => item.id}>
            {(item) => (
              <Button
                emphasis="bare"
                accessibilityLabel={item().label}
                tooltip={<Tooltip content={item().label} />}
                onPress={() => item().onSelect()}
                style={{
                  ...darkControlStyle(useResolvedTheme()),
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
            emphasis="bare"
            ref={(node) => {
              closeButton = node;
            }}
            accessibilityLabel={tr('Close full screen image')}
            tooltip={<Tooltip content={tr('Close · Esc')} />}
            onPress={dismiss}
            style={{
              ...darkControlStyle(useResolvedTheme()),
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
            <If when={images()[index() + item().step] !== undefined}>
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
                  emphasis="bare"
                  accessibilityLabel={item().step < 0 ? tr('Previous image') : tr('Next image')}
                  tooltip={
                    <Tooltip
                      content={item().step < 0 ? tr('Previous image · ←') : tr('Next image · →')}
                    />
                  }
                  onPress={inputAction(go, item().step)}
                  style={{
                    ...darkControlStyle(useResolvedTheme()),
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
              borderRadius: useResolvedTheme().terminal
                ? 0
                : lookRadius(useResolvedTheme().look, 24),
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
                  emphasis="bare"
                  accessibilityLabel={item().label()}
                  tooltip={<Tooltip content={item().label()} />}
                  onPress={inputAction(control, {
                    key: galleryImageKey(image()),
                    kind: item().kind,
                  })}
                  style={{
                    ...darkControlStyle(useResolvedTheme()),
                    minWidth: 36,
                    paddingHorizontal: 12,
                  }}
                  hoverStyle={darkHoverStyle}
                  activeStyle={darkActiveStyle}
                  focusStyle={darkFocusStyle}
                >
                  <Text
                    style={{
                      fontSize: FONT_SIZES.secondary,
                      lineHeight: useResolvedTheme().terminal ? 16 : 20,
                      color: DARK.text,
                    }}
                  >
                    {item().caption()}
                  </Text>
                </Button>
              )}
            </Each>
          </View>
        </View>
      </View>
    </WindowDialog>
  );
}
