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
  Image,
  PanResponder,
  platform,
  signal,
  Text,
  Video,
  View,
  type VideoRef,
} from 'nsh';
import { Input, type RichNodeViewProps } from 'nsh/base';
import { tr } from '../../../../shared/ui/locale';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  Tooltip,
  lookRadius,
  resolveButtonRecipe,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
  UiIcon,
} from '@maka-agent/ui';
import { formatTimestamp, normalizeVideoSrcInput, type VideoMarker } from '../markdownCodec';

export interface CapturedVideoFrame {
  readonly uri: string;
  readonly dataBase64: string;
  readonly bytes: Uint8Array;
  readonly time: number;
  readonly width: number;
  readonly height: number;
}

export interface VideoBlockCallbacks {
  resolveAssetSrc?(uri: string): Promise<string | null>;
  quoteVideo(info: {
    src: string;
    time: number;
    duration: number | null;
    markers: VideoMarker[];
    frame?: CapturedVideoFrame;
  }): void;
  insertFrameImage?(
    frame: CapturedVideoFrame,
    getInsertAfterPos?: () => number | undefined,
  ): void | Promise<void>;
}

const RATES = [1, 1.5, 2] as const;

function formatFrameDimensions(frame: CapturedVideoFrame | null): string {
  return frame && frame.width > 0 && frame.height > 0
    ? `${Math.round(frame.width)}×${Math.round(frame.height)} PNG`
    : tr('PNG frame');
}
const CAPTURE_TIMEOUT_MS = 4500;
const BASE64_ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
const BASE64_LOOKUP = (() => {
  const table = new Int16Array(128).fill(-1);
  for (let i = 0; i < BASE64_ALPHABET.length; i += 1) {
    table[BASE64_ALPHABET.charCodeAt(i)] = i;
  }
  return table;
})();

function decodeDataUriPng(uri: string): { dataBase64: string; bytes: Uint8Array } | null {
  const comma = uri.indexOf(',');
  if (comma < 0 || !uri.slice(0, comma).toLowerCase().includes(';base64')) return null;
  const raw = uri.slice(comma + 1).replace(/\s+/g, '');
  if (!raw) return null;
  const padding = raw.endsWith('==') ? 2 : raw.endsWith('=') ? 1 : 0;
  const outLen = Math.floor((raw.length * 3) / 4) - padding;
  if (outLen <= 0) return null;
  const bytes = new Uint8Array(outLen);
  let out = 0;
  for (let i = 0; i < raw.length; i += 4) {
    const c0 = raw.charCodeAt(i);
    const c1 = raw.charCodeAt(i + 1);
    const c2 = raw.charCodeAt(i + 2);
    const c3 = raw.charCodeAt(i + 3);
    const v0 = c0 < 128 ? BASE64_LOOKUP[c0] : -1;
    const v1 = c1 < 128 ? BASE64_LOOKUP[c1] : -1;
    const v2 = c2 === 61 ? 0 : c2 < 128 ? BASE64_LOOKUP[c2] : -1;
    const v3 = c3 === 61 ? 0 : c3 < 128 ? BASE64_LOOKUP[c3] : -1;
    if (v0 < 0 || v1 < 0 || v2 < 0 || v3 < 0) return null;
    const triple = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
    if (out < outLen) bytes[out++] = (triple >> 16) & 0xff;
    if (out < outLen) bytes[out++] = (triple >> 8) & 0xff;
    if (out < outLen) bytes[out++] = triple & 0xff;
  }
  return { dataBase64: raw, bytes };
}

export function createVideoBlockView(callbacks: VideoBlockCallbacks) {
  return function VideoBlockView(props: RichNodeViewProps) {
    let videoRef: VideoRef | undefined;
    let captureSeq = 0;
    let pendingCapture: {
      request: string;
      time: number;
      mode: 'preview' | 'quote';
      timer: ReturnType<typeof setTimeout>;
    } | null = null;

    cleanup(() => {
      if (pendingCapture) {
        clearTimeout(pendingCapture.timer);
        pendingCapture = null;
      }
    });

    const paused = signal(true);
    const muted = signal(false);
    const rateIdx = signal(0);
    const currentTime = signal(0);
    const duration = signal<number | null>(null);
    const barWidth = signal(320);
    const urlDraft = signal('');
    const markerDraft = signal('');
    const addingMarker = signal(false);
    const loadError = signal<string | null>(null);
    const capturing = signal(false);
    const insertingFrame = signal(false);
    const captureError = signal<string | null>(null);
    const capturedFrame = signal<CapturedVideoFrame | null>(null);
    const resolvedAsset = signal<{ uri: string; url: string } | null>(null);
    const resolvingAsset = signal(false);
    let ownedLazyBlobUrl: string | null = null;
    let alive = true;
    const revokeBlob = (url: string | null) => {
      if (
        url &&
        url.startsWith('blob:') &&
        typeof URL !== 'undefined' &&
        typeof URL.revokeObjectURL === 'function'
      ) {
        try {
          URL.revokeObjectURL(url);
        } catch {
          // Non-fatal if browser already revoked the URL.
        }
      }
    };
    cleanup(() => {
      alive = false;
      revokeBlob(ownedLazyBlobUrl);
      ownedLazyBlobUrl = null;
    });

    const src = () => (typeof props.node.attrs.src === 'string' ? props.node.attrs.src : '');
    const needsOnDemandLoad = () => {
      const current = src();
      if (!current.startsWith('note-asset://')) return false;
      return resolvedAsset()?.uri !== current;
    };
    const playbackSrc = () => {
      const current = src();
      if (!current.startsWith('note-asset://')) return current;
      const hit = resolvedAsset();
      return hit && hit.uri === current ? hit.url : '';
    };
    const loadAssetOnDemand = () => {
      const targetUri = src();
      if (!targetUri.startsWith('note-asset://') || resolvingAsset()) return;
      if (!callbacks.resolveAssetSrc) {
        loadError.set(tr('Unable to load video'));
        return;
      }
      resolvingAsset.set(true);
      loadError.set(null);
      void callbacks
        .resolveAssetSrc(targetUri)
        .then((url) => {
          if (!alive || src() !== targetUri) {
            revokeBlob(url);
            return;
          }
          if (url) {
            if (ownedLazyBlobUrl && ownedLazyBlobUrl !== url) revokeBlob(ownedLazyBlobUrl);
            ownedLazyBlobUrl = url.startsWith('blob:') ? url : null;
            resolvedAsset.set({ uri: targetUri, url });
            paused.set(false);
          } else {
            loadError.set(tr('Unable to load video'));
          }
        })
        .catch(() => {
          if (alive && src() === targetUri) loadError.set(tr('Unable to load video'));
        })
        .finally(() => {
          if (alive) resolvingAsset.set(false);
        });
    };
    const title = () => (typeof props.node.attrs.title === 'string' ? props.node.attrs.title : '');
    const markers = (): VideoMarker[] => {
      const raw = props.node.attrs.markersJson;
      if (typeof raw !== 'string') return [];
      try {
        const parsed = JSON.parse(raw) as VideoMarker[];
        return Array.isArray(parsed) ? parsed : [];
      } catch {
        return [];
      }
    };

    const progressRatio = () => {
      const dur = duration();
      if (!dur || dur <= 0) return 0;
      return Math.max(0, Math.min(1, currentTime() / dur));
    };

    const commitSrc = () => {
      const normalized = normalizeVideoSrcInput(urlDraft());
      if (!normalized) return;
      loadError.set(null);
      captureError.set(null);
      capturedFrame.set(null);
      props.updateAttributes({ src: normalized });
      urlDraft.set('');
    };

    const commitMarker = () => {
      const time = Math.round(currentTime() * 10) / 10;
      const label = markerDraft().trim() || `@${formatTimestamp(time)}`;
      const next = [...markers(), { time, label }].sort((a, b) => a.time - b.time);
      props.updateAttributes({ markersJson: JSON.stringify(next) });
      markerDraft.set('');
      addingMarker.set(false);
    };

    const removeMarker = (index: number) => {
      const next = markers().filter((_, i) => i !== index);
      props.updateAttributes({ markersJson: JSON.stringify(next) });
    };

    const seekTo = (time: number, play = true) => {
      const dur = duration();
      const clamped = dur ? Math.max(0, Math.min(dur, time)) : Math.max(0, time);
      videoRef?.seek(clamped);
      currentTime.set(clamped);
      if (play) paused.set(false);
    };

    const cycleRate = () => {
      rateIdx.set((rateIdx() + 1) % RATES.length);
    };

    const scrubToLocalX = (localX: number) => {
      const dur = duration();
      const width = barWidth();
      if (!dur || dur <= 0 || width <= 0) return;
      const ratio = Math.max(0, Math.min(1, localX / width));
      seekTo(ratio * dur, !paused());
    };

    let dragStartPageX = 0;
    let dragStartLocalX = 0;
    const scrubberPan = PanResponder.create({
      onStartShouldSetPanResponder: () => true,
      onMoveShouldSetPanResponder: () => true,
      onPanResponderGrant: (event) => {
        dragStartPageX = event.pageX;
        dragStartLocalX = event.locationX;
        scrubToLocalX(event.locationX);
      },
      onPanResponderMove: (event) => {
        scrubToLocalX(dragStartLocalX + (event.pageX - dragStartPageX));
      },
    });

    const finishCapture = (
      mode: 'preview' | 'quote',
      time: number,
      frame?: CapturedVideoFrame,
      error?: string,
    ) => {
      capturing.set(false);
      if (error) captureError.set(error);
      else captureError.set(null);
      if (frame) capturedFrame.set(frame);
      if (mode === 'quote') {
        callbacks.quoteVideo({
          src: src(),
          time,
          duration: duration(),
          markers: markers(),
          frame,
        });
      }
    };

    const requestCapture = (mode: 'preview' | 'quote') => {
      const time = currentTime();
      captureError.set(null);
      if (
        platform.idiom === 'terminal' ||
        !videoRef ||
        typeof videoRef.captureFrame !== 'function'
      ) {
        finishCapture(
          mode,
          time,
          undefined,
          mode === 'preview' ? tr('Frame capture is unavailable on this surface.') : undefined,
        );
        return;
      }
      if (pendingCapture) {
        clearTimeout(pendingCapture.timer);
        pendingCapture = null;
      }
      const request = `vf-${++captureSeq}`;
      capturing.set(true);
      const timer = setTimeout(() => {
        if (pendingCapture?.request !== request) return;
        pendingCapture = null;
        finishCapture(mode, time, undefined, tr('Timed out waiting for video frame.'));
      }, CAPTURE_TIMEOUT_MS);
      pendingCapture = { request, time, mode, timer };
      // Omit `time` so every platform captures the exact currently displayed frame
      // without triggering an unnecessary async seek race.
      videoRef.captureFrame({ request });
    };

    const handleFrameCapture = (e: {
      request: string;
      uri?: string;
      width?: number;
      height?: number;
      error?: string;
    }) => {
      const pending = pendingCapture;
      if (!pending || pending.request !== e.request) return;
      clearTimeout(pending.timer);
      pendingCapture = null;
      if (e.error || !e.uri) {
        finishCapture(pending.mode, pending.time, undefined, e.error || 'Unable to capture frame.');
        return;
      }
      const decoded = decodeDataUriPng(e.uri);
      if (!decoded) {
        finishCapture(pending.mode, pending.time, undefined, 'Captured frame payload was invalid.');
        return;
      }
      const frame: CapturedVideoFrame = {
        uri: e.uri,
        dataBase64: decoded.dataBase64,
        bytes: decoded.bytes,
        time: pending.time,
        width: typeof e.width === 'number' && e.width > 0 ? e.width : 0,
        height: typeof e.height === 'number' && e.height > 0 ? e.height : 0,
      };
      finishCapture(pending.mode, pending.time, frame);
    };

    const theme = () => useResolvedTheme();
    const r = (n: number) => (theme().terminal ? 0 : lookRadius(theme().look, n));
    const caption = () => ({
      fontSize: FONT_SIZES.secondary,
      lineHeight: theme().terminal ? 16 : 20,
    });
    const loadBtn = () =>
      resolveButtonRecipe(theme(), { emphasis: 'primary', size: 'sm', surface: 'group' });

    return (
      <View
        style={{
          marginVertical: 8,
          borderRadius: r(12),
          borderWidth: theme().geometry.lineWidth,
          borderColor: props.selected ? theme().colors.accent : theme().colors.lineSoft,
          backgroundColor: theme().surfaces.group.background,
          overflow: 'hidden',
        }}
      >
        <If
          when={src().length > 0}
          else={
            <View style={{ padding: 12, flexDirection: 'row', alignItems: 'center', gap: 8 }}>
              <UiIcon name="play" size={14} color={theme().surfaces.group.foregrounds.muted} />
              <Input
                value={urlDraft()}
                onChange={({ value }) => urlDraft.set(value)}
                onSubmit={commitSrc}
                placeholder={tr('Video URL or local file path…')}
                style={{
                  ...caption(),
                  flex: 1,
                  minWidth: 0,
                  color: theme().surfaces.group.foregrounds.text,
                }}
              />
              <Button
                emphasis="subtle"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Embed video')}
                onPress={commitSrc}
                style={{
                  minHeight: 0,
                  height: 28,
                  paddingHorizontal: 10,
                  paddingVertical: 0,
                  borderRadius: r(8),
                  justifyContent: 'center',
                }}
              >
                <Text
                  style={{
                    ...caption(),
                    color: theme().surfaces.group.foregrounds.text,
                    fontWeight: FONT_WEIGHTS.medium,
                  }}
                >
                  {tr('Embed')}
                </Text>
              </Button>
              <Button
                emphasis="quiet"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Remove block')}
                onPress={() => props.deleteNode()}
                style={{
                  minHeight: 0,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  width: 28,
                  height: 28,
                  borderRadius: r(8),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <UiIcon name="trash" size={14} color={theme().surfaces.group.foregrounds.muted} />
              </Button>
            </View>
          }
        >
          <View>
            <If
              when={platform.idiom !== 'terminal'}
              else={
                <View style={{ padding: 12, gap: 4 }}>
                  <Text
                    style={{
                      ...caption(),
                      color: theme().surfaces.group.foregrounds.text,
                      fontWeight: FONT_WEIGHTS.medium,
                    }}
                  >
                    {title() || src()}
                  </Text>
                  <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.muted }}>
                    {src()}
                  </Text>
                </View>
              }
            >
              <If
                when={!needsOnDemandLoad()}
                else={
                  <View
                    style={{
                      height: 160,
                      backgroundColor: '#000000',
                      alignItems: 'center',
                      justifyContent: 'center',
                      gap: 10,
                      padding: 16,
                    }}
                  >
                    <Text
                      style={{
                        ...caption(),
                        color: '#ffffff',
                        fontWeight: FONT_WEIGHTS.medium,
                      }}
                    >
                      {title() || tr('Video')}
                    </Text>
                    <Button
                      emphasis="primary"
                      surface="group"
                      size="sm"
                      accessibilityLabel={tr('Load video')}
                      onPress={loadAssetOnDemand}
                      style={{
                        minHeight: 0,
                        height: 32,
                        paddingHorizontal: 14,
                        paddingVertical: 0,
                        borderRadius: r(8),
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'center',
                        gap: 6,
                      }}
                    >
                      <UiIcon name="play" size={14} color={loadBtn().iconColor} />
                      <Text
                        style={{
                          ...caption(),
                          color: loadBtn().foregroundColor,
                          fontWeight: FONT_WEIGHTS.semibold,
                        }}
                      >
                        {resolvingAsset() ? tr('Loading video…') : tr('Load video')}
                      </Text>
                    </Button>
                  </View>
                }
              >
                <Video
                  ref={(node) => {
                    videoRef = node;
                  }}
                  src={playbackSrc()}
                  paused={paused()}
                  muted={muted()}
                  rate={RATES[rateIdx()]}
                  controls={false}
                  style={{ width: '100%', height: 260, backgroundColor: '#000000' }}
                  onLoad={(e) => {
                    loadError.set(null);
                    if (typeof e.duration === 'number') duration.set(e.duration);
                  }}
                  onProgress={(e) => {
                    if (typeof e.currentTime === 'number') currentTime.set(e.currentTime);
                  }}
                  onFrameCapture={handleFrameCapture}
                  onEnd={() => paused.set(true)}
                  onError={(e) => {
                    const msg = (e as { message?: string } | undefined)?.message;
                    loadError.set(
                      typeof msg === 'string' && msg.trim()
                        ? msg.trim()
                        : tr('Unable to load video'),
                    );
                  }}
                />
              </If>
            </If>

            {/* Interactive Draggable Timeline Scrubber (20px hit area, 4px visual track) */}
            <View
              onLayout={({ bounds }) => {
                if (bounds.size.width > 0) barWidth.set(bounds.size.width);
              }}
              {...(platform.idiom !== 'terminal' ? scrubberPan.panHandlers : {})}
              style={{
                height: 20,
                width: '100%',
                justifyContent: 'center',
                paddingHorizontal: 10,
                backgroundColor: theme().surfaces.group.background,
              }}
            >
              <View
                style={{
                  height: 4,
                  borderRadius: r(2),
                  backgroundColor: theme().surfaces.inline.background,
                  width: '100%',
                  overflow: 'hidden',
                }}
              >
                <View
                  style={{
                    height: 4,
                    width: `${Math.round(progressRatio() * 1000) / 10}%`,
                    backgroundColor: theme().colors.accent,
                  }}
                />
              </View>
            </View>

            {/* Compact Transport & Actions Bar */}
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                paddingHorizontal: 10,
                paddingVertical: 6,
                gap: 6,
                borderTopWidth: theme().geometry.lineWidth,
                borderTopColor: theme().colors.lineSoft,
              }}
            >
              <Button
                emphasis="quiet"
                surface="group"
                size="sm"
                accessibilityLabel={paused() ? tr('Play') : tr('Pause')}
                onPress={() => {
                  if (needsOnDemandLoad()) {
                    loadAssetOnDemand();
                    return;
                  }
                  paused.set(!paused());
                }}
                style={{
                  minHeight: 0,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  width: 26,
                  height: 26,
                  borderRadius: r(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <UiIcon
                  name={paused() ? 'play' : 'pause'}
                  size={14}
                  color={theme().surfaces.group.foregrounds.text}
                />
              </Button>

              <Text
                style={{
                  ...caption(),
                  color: theme().surfaces.group.foregrounds.secondary,
                  fontVariant: ['tabular-nums'],
                }}
              >
                {duration() !== null
                  ? `${formatTimestamp(currentTime())} / ${formatTimestamp(duration()!)}`
                  : formatTimestamp(currentTime())}
              </Text>

              <Button
                emphasis="quiet"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Playback rate')}
                onPress={cycleRate}
                style={{
                  minHeight: 0,
                  height: 24,
                  paddingHorizontal: 6,
                  paddingVertical: 0,
                  borderRadius: r(6),
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.muted }}>
                  {RATES[rateIdx()]}x
                </Text>
              </Button>

              <Button
                emphasis="quiet"
                surface="group"
                size="sm"
                accessibilityLabel={muted() ? tr('Unmute video') : tr('Mute video')}
                onPress={() => muted.set(!muted())}
                style={{
                  minHeight: 0,
                  height: 24,
                  paddingHorizontal: 6,
                  paddingVertical: 0,
                  borderRadius: r(6),
                  justifyContent: 'center',
                }}
              >
                <Text
                  style={{
                    ...caption(),
                    color: muted()
                      ? theme().surfaces.group.foregrounds.accentText
                      : theme().surfaces.group.foregrounds.muted,
                  }}
                >
                  {muted() ? tr('Muted') : tr('Sound')}
                </Text>
              </Button>

              <View style={{ flex: 1 }} />

              <Button
                emphasis="quiet"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Mark timestamp')}
                tooltip={
                  <Tooltip
                    content={tr('Bookmark @{time}', { time: formatTimestamp(currentTime()) })}
                  />
                }
                onPress={() => addingMarker.set(!addingMarker())}
                style={{
                  minHeight: 0,
                  height: 24,
                  paddingHorizontal: 7,
                  paddingVertical: 0,
                  borderRadius: r(6),
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'center',
                  gap: 4,
                }}
              >
                <UiIcon name="pin" size={12} color={theme().surfaces.group.foregrounds.secondary} />
                <Text
                  style={{
                    ...caption(),
                    color: theme().surfaces.group.foregrounds.secondary,
                    fontVariant: ['tabular-nums'],
                  }}
                >
                  @{formatTimestamp(currentTime())}
                </Text>
              </Button>

              <Button
                emphasis="subtle"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Capture video frame')}
                tooltip={
                  <Tooltip
                    content={
                      capturing()
                        ? tr('Capturing frame…')
                        : tr('Capture frame @{time} (Insert or Quote)', {
                            time: formatTimestamp(currentTime()),
                          })
                    }
                  />
                }
                disabled={capturing()}
                onPress={() => requestCapture('preview')}
                style={{
                  minHeight: 0,
                  height: 24,
                  paddingHorizontal: 8,
                  paddingVertical: 0,
                  borderRadius: r(6),
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'center',
                  gap: 4,
                }}
              >
                <UiIcon
                  name="camera"
                  size={13}
                  color={theme().surfaces.group.foregrounds.accentText}
                />
                <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.text }}>
                  {tr('Frame')}
                </Text>
              </Button>

              <Button
                emphasis="quiet"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Remove video')}
                onPress={() => props.deleteNode()}
                style={{
                  minHeight: 0,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  width: 26,
                  height: 26,
                  borderRadius: r(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <UiIcon name="trash" size={13} color={theme().surfaces.group.foregrounds.muted} />
              </Button>
            </View>

            <If when={loadError() !== null}>
              <View style={{ paddingHorizontal: 10, paddingBottom: 6 }}>
                <Text
                  style={{
                    ...caption(),
                    color: resolveSurfaceStatusForeground(theme(), 'group', 'danger'),
                  }}
                >
                  {loadError()!}
                </Text>
              </View>
            </If>

            <If when={captureError() !== null}>
              <View style={{ paddingHorizontal: 10, paddingBottom: 6 }}>
                <Text
                  style={{
                    ...caption(),
                    color: resolveSurfaceStatusForeground(theme(), 'group', 'danger'),
                  }}
                >
                  {captureError()!}
                </Text>
              </View>
            </If>

            <If when={capturedFrame() !== null}>
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 10,
                  paddingHorizontal: 10,
                  paddingVertical: 8,
                  borderTopWidth: theme().geometry.lineWidth,
                  borderTopColor: theme().colors.lineSoft,
                  backgroundColor: theme().surfaces.inline.background,
                }}
              >
                <Image
                  src={capturedFrame()?.uri ?? ''}
                  style={{
                    width: 72,
                    height: 42,
                    borderRadius: r(6),
                    backgroundColor: '#000000',
                    objectFit: 'cover',
                  }}
                />
                <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                  <Text
                    style={{
                      ...caption(),
                      color: theme().surfaces.inline.foregrounds.text,
                      fontWeight: FONT_WEIGHTS.medium,
                    }}
                  >
                    {tr('Frame @{time}', { time: formatTimestamp(capturedFrame()?.time ?? 0) })}
                  </Text>
                  <Text style={{ ...caption(), color: theme().surfaces.inline.foregrounds.muted }}>
                    {formatFrameDimensions(capturedFrame())}
                  </Text>
                </View>
                <If when={Boolean(callbacks.insertFrameImage)}>
                  <Button
                    emphasis="default"
                    surface="group"
                    size="sm"
                    accessibilityLabel={tr('Insert captured frame into note')}
                    disabled={insertingFrame()}
                    onPress={() => {
                      const frame = capturedFrame();
                      if (!frame || insertingFrame() || !callbacks.insertFrameImage) return;
                      insertingFrame.set(true);
                      void Promise.resolve(
                        callbacks.insertFrameImage(frame, () => {
                          if (!alive) return undefined;
                          const pos = props.getPos();
                          return typeof pos === 'number' ? pos + 1 : undefined;
                        }),
                      ).finally(() => {
                        if (alive) insertingFrame.set(false);
                      });
                    }}
                    style={{
                      minHeight: 0,
                      height: 24,
                      paddingHorizontal: 8,
                      paddingVertical: 0,
                      borderRadius: r(6),
                      backgroundColor: theme().surfaces.group.background,
                      borderWidth: theme().geometry.lineWidth,
                      borderColor: theme().colors.lineSoft,
                      justifyContent: 'center',
                    }}
                  >
                    <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.text }}>
                      {tr('Insert')}
                    </Text>
                  </Button>
                </If>
                <Button
                  emphasis="default"
                  surface="group"
                  size="sm"
                  accessibilityLabel={tr('Attach captured frame to Session')}
                  onPress={() => {
                    const frame = capturedFrame();
                    if (!frame) return;
                    callbacks.quoteVideo({
                      src: src(),
                      time: frame.time,
                      duration: duration(),
                      markers: markers(),
                      frame,
                    });
                  }}
                  style={{
                    minHeight: 0,
                    height: 24,
                    paddingHorizontal: 8,
                    paddingVertical: 0,
                    borderRadius: r(6),
                    backgroundColor: theme().surfaces.group.background,
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: theme().colors.accent,
                    justifyContent: 'center',
                  }}
                >
                  <Text
                    style={{ ...caption(), color: theme().surfaces.group.foregrounds.accentText }}
                  >
                    {tr('Quote')}
                  </Text>
                </Button>
                <Button
                  emphasis="quiet"
                  surface="group"
                  size="sm"
                  accessibilityLabel={tr('Dismiss frame preview')}
                  onPress={() => capturedFrame.set(null)}
                  style={{
                    minHeight: 0,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    width: 22,
                    height: 22,
                    borderRadius: r(6),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <UiIcon
                    name="close"
                    size={12}
                    color={theme().surfaces.inline.foregrounds.muted}
                  />
                </Button>
              </View>
            </If>

            <If when={addingMarker()}>
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                  paddingHorizontal: 10,
                  paddingBottom: 8,
                }}
              >
                <Text
                  style={{ ...caption(), color: theme().surfaces.group.foregrounds.accentText }}
                >
                  @{formatTimestamp(currentTime())}
                </Text>
                <Input
                  value={markerDraft()}
                  onChange={({ value }) => markerDraft.set(value)}
                  onSubmit={commitMarker}
                  placeholder={tr('Note at this timestamp…')}
                  autoFocus
                  style={{
                    ...caption(),
                    flex: 1,
                    minWidth: 0,
                    color: theme().surfaces.group.foregrounds.text,
                  }}
                />
                <Button
                  emphasis="subtle"
                  surface="group"
                  size="sm"
                  accessibilityLabel={tr('Save marker')}
                  onPress={commitMarker}
                  style={{
                    minHeight: 0,
                    height: 24,
                    paddingHorizontal: 8,
                    paddingVertical: 0,
                    borderRadius: r(6),
                    justifyContent: 'center',
                  }}
                >
                  <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.text }}>
                    {tr('Add')}
                  </Text>
                </Button>
              </View>
            </If>

            <If when={markers().length > 0}>
              <View
                style={{
                  flexDirection: 'row',
                  flexWrap: 'wrap',
                  gap: 6,
                  paddingHorizontal: 10,
                  paddingBottom: 8,
                }}
              >
                {markers().map((marker, idx) => (
                  <View
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 4,
                      paddingHorizontal: 8,
                      paddingVertical: 3,
                      borderRadius: r(PILL),
                      backgroundColor: theme().surfaces.inline.background,
                      borderWidth: theme().geometry.lineWidth,
                      borderColor: theme().colors.lineSoft,
                    }}
                  >
                    <Button
                      emphasis="bare"
                      surface="group"
                      accessibilityLabel={tr('Seek to {time}', {
                        time: formatTimestamp(marker.time),
                      })}
                      onPress={() => seekTo(marker.time, true)}
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'flex-start',
                        gap: 4,
                      }}
                    >
                      <Text
                        style={{
                          ...caption(),
                          color: theme().surfaces.inline.foregrounds.accentText,
                          fontWeight: FONT_WEIGHTS.medium,
                        }}
                      >
                        @{formatTimestamp(marker.time)}
                      </Text>
                      <Text
                        style={{ ...caption(), color: theme().surfaces.inline.foregrounds.text }}
                      >
                        {marker.label}
                      </Text>
                    </Button>
                    <Button
                      emphasis="quiet"
                      surface="group"
                      size="sm"
                      accessibilityLabel={tr('Delete marker')}
                      onPress={() => removeMarker(idx)}
                      style={{
                        minHeight: 0,
                        paddingHorizontal: 0,
                        paddingVertical: 0,
                        width: 16,
                        height: 16,
                        alignItems: 'center',
                        justifyContent: 'center',
                      }}
                    >
                      <UiIcon
                        name="close"
                        size={10}
                        color={theme().surfaces.inline.foregrounds.muted}
                      />
                    </Button>
                  </View>
                ))}
              </View>
            </If>
          </View>
        </If>
      </View>
    );
  };
}
