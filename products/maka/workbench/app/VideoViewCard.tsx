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
import { activityFailure } from './toolActivityPresentation';
import { formatVideoTimecode, parseVideoView } from './toolNativeActivity';
import { toolImageRead, type ToolImageRef } from './ToolImage';
import {
  createToolSource,
  OriginalToolSource,
  ToolFieldDivider,
  type ToolSourceRef,
} from './ToolSource';
import {
  FONT_SIZES,
  lookRadius,
  PILL,
  resolveSurfaceStatusForeground,
  Tooltip,
  useResolvedTheme,
} from '@maka-agent/ui';

const FRAME_BOX = { width: 112, height: 64 } as const;
const MIN_BAR_FRACTION = 0.03;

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
  const through = props.through;
  const args = createToolSource(host, props.args, props.sessionId, through);
  const output = props.output && createToolSource(host, props.output, props.sessionId, through);
  const parsed = computed(() => parseVideoView(args.json(), output?.json()));
  const loadError = () => args.error() || output?.error();
  const showLoading = delayed(
    () => !loadError() && (!args.complete() || (output !== null && !output.complete())),
    LOADING_DELAY_MS,
  );
  const failureMessage = () => {
    if (!props.isError) return null;
    if (output && !output.complete()) return null;
    if (output) {
      const payload = output.format() === 'json' ? output.json() : output.content();
      const failure = activityFailure(payload);
      if (failure?.kind === 'failure') return failure.message;
    }
    return tr('Video inspection failed');
  };
  const hasUnexpectedOutput = () =>
    !props.isError &&
    output !== null &&
    output.complete() &&
    !output.error() &&
    !parsed().hasResult;

  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const resolvedFrames = computed(() => {
    const info = parsed();
    return props.images().map((ref, index) => {
      const read = toolImageRead(props.sessionId, through, ref);
      const uri = host.assetUri(immutableAsset('tool-image', read));
      const ts = info.frameTimestamps[index] ?? null;
      const timeLabel = ts !== null ? formatVideoTimecode(ts, true) : `#${index + 1}`;
      const viewerTitle =
        ts !== null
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

  const theme = () => useResolvedTheme();
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const specSummary = () => {
    const info = parsed();
    const dims = info.width && info.height ? `${info.width}×${info.height}` : null;
    const durationOnly = !info.window && info.duration ? formatVideoTimecode(info.duration) : null;
    const count = info.frameCount ?? props.images().length;
    const frames = count > 0 ? tr('{count} frames', { count }) : null;
    return [dims, durationOnly, frames].filter(Boolean).join(' · ');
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
                      parsed().fullPath && parsed().fullPath !== parsed().target ? (
                        <Tooltip content={parsed().fullPath!} />
                      ) : undefined
                    }
                    style={[
                      {
                        ...captionStyle(),
                        color: theme().surfaces.sheet.foregrounds.text,
                        flexShrink: 1,
                        minWidth: 0,
                      },
                      { numberOfLines: 1, textOverflow: 'ellipsis' },
                    ]}
                  >
                    {parsed().target!}
                  </Text>
                </If>
                <If when={specSummary() !== ''}>
                  <Text
                    style={[
                      {
                        ...captionStyle(),
                        color: theme().surfaces.sheet.foregrounds.muted,
                        flexShrink: 0,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {specSummary()}
                  </Text>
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
                      borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
                      backgroundColor: theme().surfaces.group.background,
                      borderWidth: theme().geometry.lineWidth,
                      borderColor: theme().colors.line,
                    }}
                  >
                    <Icon
                      name="audio"
                      size={11}
                      color={theme().surfaces.group.foregrounds.secondary}
                    />
                    <Text
                      style={{
                        ...captionStyle(),
                        color: theme().surfaces.group.foregrounds.secondary,
                      }}
                    >
                      {tr('Audio')}
                    </Text>
                  </View>
                </If>
                <If when={backendLabel()}>
                  <View
                    style={{
                      paddingHorizontal: 6,
                      paddingVertical: 2,
                      borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
                      backgroundColor: theme().surfaces.group.background,
                      borderWidth: theme().geometry.lineWidth,
                      borderColor: theme().colors.line,
                    }}
                  >
                    <Text
                      style={{
                        ...captionStyle(),
                        color: theme().surfaces.group.foregrounds.muted,
                      }}
                    >
                      {backendLabel()!}
                    </Text>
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
                    backgroundColor: theme().colors.line,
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
                      backgroundColor: theme().colors.accent,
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
                    fontFamily: 'monospace',
                    ...captionStyle(),
                    color: theme().surfaces.sheet.foregrounds.secondary,
                  }}
                >
                  {`${formatVideoTimecode(parsed().window![0])} – ${formatVideoTimecode(parsed().window![1])}${
                    parsed().hasMore ? ' →' : ''
                  }`}
                </Text>
                <If when={parsed().duration}>
                  <Text
                    style={{
                      fontFamily: 'monospace',
                      ...captionStyle(),
                      color: theme().surfaces.sheet.foregrounds.muted,
                    }}
                  >
                    {formatVideoTimecode(parsed().duration!)}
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
                      mini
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
                          fontFamily: 'monospace',
                          fontSize: FONT_SIZES.caption,
                          lineHeight: 16,
                          color: theme().surfaces.sheet.foregrounds.muted,
                        },
                        { numberOfLines: 1, textOverflow: 'ellipsis' },
                      ]}
                    >
                      {frame().timeLabel}
                    </Text>
                  </View>
                )}
              </Each>
            </View>
          </If>

          <If when={loadError()}>
            <Text
              style={[
                {
                  ...captionStyle(),
                  color: resolveSurfaceStatusForeground(theme(), 'sheet', 'danger'),
                },
                { userSelect: 'text' },
              ]}
            >
              {loadError()!}
            </Text>
          </If>

          <If when={!loadError() && failureMessage()}>
            <Text
              style={[
                {
                  ...captionStyle(),
                  color: resolveSurfaceStatusForeground(theme(), 'sheet', 'danger'),
                },
                { userSelect: 'text' },
              ]}
            >
              {failureMessage()!}
            </Text>
          </If>

          <If when={hasUnexpectedOutput()}>
            <OriginalToolSource source={output!} label={tr('Original result')} tone="output" />
          </If>

          <If when={showLoading()}>
            <LoadingIndicator
              label={tr('Reading details…')}
              color={theme().surfaces.sheet.foregrounds.muted}
            />
          </If>

          <If when={viewing() !== null && gallery().length > 0}>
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
      <If when={output !== null}>
        <ToolFieldDivider />
        <OriginalToolSource source={output!} label={tr('Original result')} tone="output" />
      </If>
    </If>
  );
}
