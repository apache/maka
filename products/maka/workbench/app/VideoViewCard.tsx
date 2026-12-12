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

import { cleanup, computed, signal, Text, View } from 'nsh';
import { Icon } from './Icon';
import { ImageThumbnail, type ImagePreview } from './ImageThumbnail';
import { ImageViewer } from './ImageViewer';
import { useHost } from './host';
import { immutableAsset } from './immutableAsset';
import { tr } from './locale';
import { delayed } from './delayed';
import { LOADING_DELAY_MS, LoadingIndicator } from './Loading';
import { record } from './toolCards';
import { toolImageRead, type ToolImageRef } from './ToolImage';
import {
  createToolSource,
  OriginalToolSource,
  ToolFieldDivider,
  type ToolSourceRef,
} from './ToolSource';
import {
  C,
  captionTextStyle,
  codeTextStyle,
  lineWidth,
  PILL,
  radius,
  secondaryTextStyle,
  textTooltip,
} from './ui';

type ParsedVideoView = {
  target: string | null;
  fullPath: string | null;
  duration: number | null;
  window: [number, number] | null;
  width: number | null;
  height: number | null;
  frameCount: number | null;
  frameTimestamps: number[];
  audioStatus: string | null;
  hasMore: boolean;
  backend: string | null;
};

const FRAME_BOX = { width: 112, height: 64 } as const;
const MIN_BAR_FRACTION = 0.03;

function formatTimecode(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds < 0) return '0:00';
  const totalTenths = Math.round(seconds * 10);
  const tenths = totalTenths % 10;
  const totalSeconds = Math.floor(totalTenths / 10);
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  const secs = totalSeconds % 60;
  const base =
    hours > 0
      ? `${hours}:${String(minutes).padStart(2, '0')}:${String(secs).padStart(2, '0')}`
      : `${minutes}:${String(secs).padStart(2, '0')}`;
  return tenths > 0 ? `${base}.${tenths}` : base;
}

function basename(raw: string): string {
  const trimmed = raw.trim();
  const slash = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
  return slash >= 0 && slash < trimmed.length - 1 ? trimmed.slice(slash + 1) : trimmed;
}

export function unwrapVideoViewResult(value: unknown): Record<string, unknown> | null {
  const direct = record(value);
  if (direct) return direct;
  if (!Array.isArray(value)) return null;
  for (const item of value) {
    const part = record(item);
    if (part?.kind === 'text' && typeof part.text === 'string') {
      try {
        const parsed = record(JSON.parse(part.text));
        if (parsed) return parsed;
      } catch {}
    }
  }
  return null;
}

function parseVideoView(argsValue: unknown, resultValue: unknown): ParsedVideoView {
  const args = record(argsValue);
  const res = unwrapVideoViewResult(resultValue);
  const fullPath = typeof args?.path === 'string' && args.path.trim() ? args.path.trim() : null;
  const fileName =
    typeof res?.file_name === 'string' && res.file_name.trim() ? res.file_name.trim() : null;
  const target = fileName ?? (fullPath ? basename(fullPath) : null);

  const duration =
    typeof res?.duration_seconds === 'number' &&
    Number.isFinite(res.duration_seconds) &&
    res.duration_seconds > 0
      ? res.duration_seconds
      : null;

  const rawWin = Array.isArray(res?.window_seconds) ? res.window_seconds : null;
  const window: [number, number] | null =
    rawWin &&
    rawWin.length === 2 &&
    typeof rawWin[0] === 'number' &&
    typeof rawWin[1] === 'number' &&
    Number.isFinite(rawWin[0]) &&
    Number.isFinite(rawWin[1])
      ? [rawWin[0], rawWin[1]]
      : null;

  const width =
    typeof res?.width === 'number' && Number.isFinite(res.width) && res.width > 0
      ? res.width
      : null;
  const height =
    typeof res?.height === 'number' && Number.isFinite(res.height) && res.height > 0
      ? res.height
      : null;
  const frameCount =
    typeof res?.frame_count === 'number' && Number.isFinite(res.frame_count)
      ? res.frame_count
      : null;
  const frameTimestamps = Array.isArray(res?.frame_timestamps)
    ? res.frame_timestamps.filter((v): v is number => typeof v === 'number' && Number.isFinite(v))
    : [];
  const audioStatus = typeof res?.audio_status === 'string' ? res.audio_status : null;
  const hasMore = typeof res?.next_cursor === 'string' && res.next_cursor.length > 0;
  const backend = typeof res?.backend === 'string' ? res.backend : null;

  return {
    target,
    fullPath,
    duration,
    window,
    width,
    height,
    frameCount,
    frameTimestamps,
    audioStatus,
    hasMore,
    backend,
  };
}

export function VideoViewCard(props: {
  args: ToolSourceRef;
  output: ToolSourceRef | null;
  images: () => ToolImageRef[];
  sessionId: string;
  through: number;
  original(): boolean;
  isError: boolean;
}) {
  const host = useHost();
  const args = createToolSource(host, props.args, props.sessionId, props.through);
  const output =
    props.output && createToolSource(host, props.output, props.sessionId, props.through);
  const parsed = computed(() => parseVideoView(args.json(), output?.json()));
  const loadError = () => args.error() || output?.error();
  const showLoading = delayed(
    () => !loadError() && (!args.complete() || (output !== null && !output.complete())),
    LOADING_DELAY_MS,
  );

  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const resolvedFrames = computed(() => {
    const info = parsed();
    return props.images().map((ref, index) => {
      const read = toolImageRead(props.sessionId, props.through, ref);
      const uri = host.assetUri(immutableAsset('tool-image', read));
      const ts = info.frameTimestamps[index];
      const timeLabel = ts !== undefined ? formatTimecode(ts) : `#${index + 1}`;
      const viewerTitle =
        ts !== undefined
          ? info.target
            ? `${tr('Frame @{time}', { time: timeLabel })} · ${info.target}`
            : tr('Frame @{time}', { time: timeLabel })
          : info.target
            ? `${tr('Frame')} ${index + 1} · ${info.target}`
            : `${tr('Frame')} ${index + 1}`;
      return { key: ref.key, read, uri, timeLabel, viewerTitle };
    });
  });

  const viewing = signal<{ start: string; opened?: ImagePreview } | null>(null);
  const gallery = computed(() => {
    const view = viewing();
    if (!view) return [];
    const opened = view.opened;
    return resolvedFrames().map((frame) => ({
      uri: frame.uri,
      title: frame.viewerTitle,
      ...(opened?.uri === frame.uri ? { width: opened.width, height: opened.height } : {}),
    }));
  });

  const barSegments = computed(() => {
    const info = parsed();
    if (!info.duration || !info.window) return null;
    const total = info.duration;
    const startFrac = Math.max(0, Math.min(1, info.window[0] / total));
    const endFrac = Math.max(startFrac, Math.min(1, info.window[1] / total));
    const span = Math.max(MIN_BAR_FRACTION, endFrac - startFrac);
    const before = Math.min(startFrac, 1 - span);
    const after = Math.max(0, 1 - before - span);
    return { before, span, after };
  });

  const backendLabel = () => {
    const backend = parsed().backend;
    if (backend === 'codex_cloud') return 'Codex Cloud';
    if (backend === 'local_ffmpeg') return tr('Local decoder');
    return null;
  };

  const specSummary = () => {
    const info = parsed();
    const dims = info.width && info.height ? `${info.width}×${info.height}` : null;
    const count = info.frameCount ?? props.images().length;
    const frames = count > 0 ? tr('{count} frames', { count: String(count) }) : null;
    return [dims, frames].filter(Boolean).join(' · ');
  };

  return (
    <If
      when={props.original()}
      else={
        <View style={{ gap: 10, minWidth: 0 }}>
          <If when={parsed().target || specSummary() || backendLabel()}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                flexWrap: 'wrap',
                gap: 8,
                minWidth: 0,
              }}
            >
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                  minWidth: 0,
                  flexShrink: 1,
                }}
              >
                <If when={parsed().target}>
                  <Text
                    tooltip={
                      parsed().fullPath && parsed().fullPath !== parsed().target
                        ? textTooltip(() => parsed().fullPath!)
                        : undefined
                    }
                    style={[
                      { ...secondaryTextStyle, color: C.text, flexShrink: 1, minWidth: 0 },
                      { numberOfLines: 1, textOverflow: 'ellipsis' },
                    ]}
                  >
                    {parsed().target!}
                  </Text>
                </If>
                <If when={specSummary() !== ''}>
                  <Text style={{ ...captionTextStyle, color: C.muted }}>{specSummary()}</Text>
                </If>
              </View>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 0 }}>
                <If when={parsed().audioStatus === 'present'}>
                  <View
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 4,
                      paddingHorizontal: 6,
                      paddingVertical: 2,
                      borderRadius: radius(PILL),
                      backgroundColor: C.surface,
                      borderWidth: lineWidth(),
                      borderColor: C.line,
                    }}
                  >
                    <Icon name="audio" size={11} color={C.secondary} />
                    <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('Audio')}</Text>
                  </View>
                </If>
                <If when={backendLabel()}>
                  <View
                    style={{
                      paddingHorizontal: 6,
                      paddingVertical: 2,
                      borderRadius: radius(PILL),
                      backgroundColor: C.surface,
                      borderWidth: lineWidth(),
                      borderColor: C.line,
                    }}
                  >
                    <Text style={{ ...captionTextStyle, color: C.muted }}>{backendLabel()!}</Text>
                  </View>
                </If>
              </View>
            </View>
          </If>

          <If when={parsed().window}>
            <View style={{ gap: 4, minWidth: 0 }}>
              <If when={barSegments()}>
                <View
                  style={{
                    height: 4,
                    width: '100%',
                    borderRadius: 2,
                    backgroundColor: C.line,
                    overflow: 'hidden',
                    flexDirection: 'row',
                  }}
                >
                  <If when={barSegments()!.before > 0}>
                    <View style={{ flexGrow: barSegments()!.before, flexBasis: 0 }} />
                  </If>
                  <View
                    style={{
                      flexGrow: barSegments()!.span,
                      flexBasis: 0,
                      borderRadius: 2,
                      backgroundColor: C.accent,
                    }}
                  />
                  <If when={barSegments()!.after > 0}>
                    <View style={{ flexGrow: barSegments()!.after, flexBasis: 0 }} />
                  </If>
                </View>
              </If>
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: 8,
                }}
              >
                <Text
                  style={{
                    ...codeTextStyle,
                    fontSize: captionTextStyle.fontSize,
                    lineHeight: captionTextStyle.lineHeight,
                    color: C.secondary,
                  }}
                >
                  {`${formatTimecode(parsed().window![0])} – ${formatTimecode(parsed().window![1])}${
                    parsed().hasMore ? ' →' : ''
                  }`}
                </Text>
                <If when={parsed().duration}>
                  <Text
                    style={{
                      ...codeTextStyle,
                      fontSize: captionTextStyle.fontSize,
                      lineHeight: captionTextStyle.lineHeight,
                      color: C.muted,
                    }}
                  >
                    {formatTimecode(parsed().duration!)}
                  </Text>
                </If>
              </View>
            </View>
          </If>

          <If when={resolvedFrames().length > 0}>
            <View
              style={{
                flexDirection: 'row',
                flexWrap: 'wrap',
                gap: 8,
                minWidth: 0,
              }}
            >
              <Each of={resolvedFrames()} key={(frame) => frame.key}>
                {(frame) => (
                  <View style={{ width: FRAME_BOX.width, gap: 4, alignItems: 'center' }}>
                    <ImageThumbnail
                      compact
                      hoverPreview
                      box={FRAME_BOX}
                      source={{ kind: 'tool-image', read: frame().read }}
                      uri={frame().uri}
                      label={frame().viewerTitle}
                      preview={(opened) => {
                        if (alive) viewing.set({ start: opened.uri, opened });
                      }}
                    />
                    <Text
                      style={[
                        {
                          ...codeTextStyle,
                          fontSize: 11,
                          lineHeight: 14,
                          color: C.muted,
                        },
                        { numberOfLines: 1 },
                      ]}
                    >
                      {frame().timeLabel}
                    </Text>
                  </View>
                )}
              </Each>
            </View>
          </If>

          <If when={loadError() || props.isError}>
            <If
              when={output && props.isError}
              else={
                <Text style={{ ...secondaryTextStyle, color: C.danger }}>
                  {loadError() || tr('Video inspection failed')}
                </Text>
              }
            >
              <OriginalToolSource source={output!} label={tr('Original result')} tone="output" />
            </If>
          </If>

          <If when={showLoading()}>
            <LoadingIndicator label={tr('Reading details…')} color={C.muted} />
          </If>

          <If when={viewing()}>
            <ImageViewer
              images={gallery}
              start={viewing()!.start}
              close={() => {
                const opened = viewing()?.opened;
                viewing.set(null);
                opened?.restoreFocus?.();
              }}
            />
          </If>
        </View>
      }
    >
      <OriginalToolSource source={args} label={tr('Original arguments')} />
      <If when={output}>
        <ToolFieldDivider />
        <OriginalToolSource source={output!} label={tr('Original result')} tone="output" />
      </If>
    </If>
  );
}
