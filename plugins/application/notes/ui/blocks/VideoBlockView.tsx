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

import { platform, signal, Text, Video, View, type VideoRef } from 'nsh';
import { Input, type RichNodeViewProps } from 'nsh/base';
import { Icon } from '../../../../../products/maka/workbench/app/Icon';
import {
  Button,
  C,
  captionTextStyle,
  fontWeights,
  lineWidth,
  radius,
  textTooltip,
} from '../../../../../products/maka/workbench/app/ui';
import { formatTimestamp, type VideoMarker } from '../markdownCodec';

export interface VideoBlockCallbacks {
  quoteVideo(info: {
    src: string;
    time: number;
    duration: number | null;
    markers: VideoMarker[];
  }): void;
}

const RATES = [1, 1.5, 2] as const;

export function createVideoBlockView(callbacks: VideoBlockCallbacks) {
  return function VideoBlockView(props: RichNodeViewProps) {
    let videoRef: VideoRef | undefined;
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

    const src = () => (typeof props.node.attrs.src === 'string' ? props.node.attrs.src : '');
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
      const trimmed = urlDraft().trim();
      if (!trimmed) return;
      loadError.set(null);
      const normalized =
        trimmed.startsWith('/') && !trimmed.startsWith('file://') ? `file://${trimmed}` : trimmed;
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

    return (
      <View
        style={{
          marginVertical: 8,
          borderRadius: radius(12),
          borderWidth: lineWidth(),
          borderColor: props.selected ? C.accent : C.lineSoft,
          backgroundColor: C.card,
          overflow: 'hidden',
        }}
      >
        <If
          when={src().length > 0}
          else={
            <View style={{ padding: 12, flexDirection: 'row', alignItems: 'center', gap: 8 }}>
              <Icon name="play" size={14} color={C.muted} />
              <Input
                value={urlDraft()}
                onChange={({ value }) => urlDraft.set(value)}
                onSubmit={commitSrc}
                placeholder="Video URL or local file path…"
                style={{ ...captionTextStyle, flex: 1, minWidth: 0, color: C.text }}
              />
              <Button
                accessibilityLabel="Embed video"
                onPress={commitSrc}
                style={{
                  height: 28,
                  paddingHorizontal: 10,
                  borderRadius: radius(8),
                  backgroundColor: C.raised,
                  justifyContent: 'center',
                }}
              >
                <Text
                  style={{ ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium }}
                >
                  Embed
                </Text>
              </Button>
              <Button
                accessibilityLabel="Remove block"
                onPress={() => props.deleteNode()}
                style={{
                  width: 28,
                  height: 28,
                  borderRadius: radius(8),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="trash" size={14} color={C.muted} />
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
                    style={{ ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium }}
                  >
                    {title() || src()}
                  </Text>
                  <Text style={{ ...captionTextStyle, color: C.muted }}>{src()}</Text>
                </View>
              }
            >
              <Video
                ref={(node) => {
                  videoRef = node;
                }}
                src={src()}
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
                onEnd={() => paused.set(true)}
                onError={(e) => {
                  const msg = (e as { message?: string } | undefined)?.message;
                  loadError.set(
                    typeof msg === 'string' && msg.trim() ? msg.trim() : 'Unable to load video',
                  );
                }}
              />
            </If>

            {/* Interactive Timeline Scrubber */}
            <View
              onLayout={({ bounds }) => {
                if (bounds.size.width > 0) barWidth.set(bounds.size.width);
              }}
              onPress={(event) => {
                const dur = duration();
                const locX = (event as { location?: { x?: number } })?.location?.x;
                if (dur && dur > 0 && typeof locX === 'number') {
                  seekTo((locX / barWidth()) * dur, !paused());
                }
              }}
              style={{
                height: 6,
                backgroundColor: C.raised,
                width: '100%',
                position: 'relative',
              }}
            >
              <View
                style={{
                  height: 6,
                  width: `${Math.round(progressRatio() * 1000) / 10}%`,
                  backgroundColor: C.accent,
                }}
              />
            </View>

            {/* Compact Transport & Actions Bar */}
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                paddingHorizontal: 10,
                paddingVertical: 6,
                gap: 6,
                borderTopWidth: lineWidth(),
                borderTopColor: C.lineSoft,
              }}
            >
              <Button
                accessibilityLabel={paused() ? 'Play' : 'Pause'}
                onPress={() => paused.set(!paused())}
                style={{
                  width: 26,
                  height: 26,
                  borderRadius: radius(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name={paused() ? 'play' : 'pause'} size={14} color={C.text} />
              </Button>

              <Text style={{ ...captionTextStyle, color: C.secondary }}>
                {duration() !== null
                  ? `${formatTimestamp(currentTime())} / ${formatTimestamp(duration()!)}`
                  : formatTimestamp(currentTime())}
              </Text>

              <Button
                accessibilityLabel="Playback rate"
                onPress={cycleRate}
                style={{
                  height: 24,
                  paddingHorizontal: 6,
                  borderRadius: radius(6),
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.muted }}>{RATES[rateIdx()]}x</Text>
              </Button>

              <View style={{ flex: 1 }} />

              <Button
                accessibilityLabel="Mark timestamp"
                tooltip={textTooltip(() => `Bookmark @${formatTimestamp(currentTime())}`)}
                onPress={() => addingMarker.set(!addingMarker())}
                style={{
                  height: 24,
                  paddingHorizontal: 8,
                  borderRadius: radius(6),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 4,
                }}
              >
                <Icon name="pin" size={12} color={C.secondary} />
                <Text style={{ ...captionTextStyle, color: C.secondary }}>
                  @{formatTimestamp(currentTime())}
                </Text>
              </Button>

              <Button
                accessibilityLabel="Diagnose frame with Agent"
                tooltip={textTooltip(() => 'Quote timestamp & frame to Session')}
                onPress={() =>
                  callbacks.quoteVideo({
                    src: src(),
                    time: currentTime(),
                    duration: duration(),
                    markers: markers(),
                  })
                }
                style={{
                  width: 26,
                  height: 26,
                  borderRadius: radius(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="ask" size={14} color={C.accentText} />
              </Button>

              <Button
                accessibilityLabel="Remove video"
                onPress={() => props.deleteNode()}
                style={{
                  width: 26,
                  height: 26,
                  borderRadius: radius(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="trash" size={13} color={C.muted} />
              </Button>
            </View>

            <If when={loadError() !== null}>
              <View style={{ paddingHorizontal: 10, paddingBottom: 6 }}>
                <Text style={{ ...captionTextStyle, color: C.danger }}>{loadError()!}</Text>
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
                <Text style={{ ...captionTextStyle, color: C.accentText }}>
                  @{formatTimestamp(currentTime())}
                </Text>
                <Input
                  value={markerDraft()}
                  onChange={({ value }) => markerDraft.set(value)}
                  onSubmit={commitMarker}
                  placeholder="Note at this timestamp…"
                  autoFocus
                  style={{ ...captionTextStyle, flex: 1, minWidth: 0, color: C.text }}
                />
                <Button
                  accessibilityLabel="Save bookmark"
                  onPress={commitMarker}
                  style={{
                    height: 24,
                    paddingHorizontal: 8,
                    borderRadius: radius(6),
                    backgroundColor: C.raised,
                    justifyContent: 'center',
                  }}
                >
                  <Text style={{ ...captionTextStyle, color: C.text }}>Add</Text>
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
                <Each of={markers()} key={(m, i) => `${m.time}-${i}`}>
                  {(marker, index) => (
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 4,
                        paddingLeft: 8,
                        paddingRight: 4,
                        height: 24,
                        borderRadius: radius(999),
                        backgroundColor: C.raised,
                      }}
                    >
                      <Button
                        accessibilityLabel={`Seek to ${formatTimestamp(marker().time)}`}
                        onPress={() => seekTo(marker().time)}
                        style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}
                      >
                        <Text
                          style={{
                            ...captionTextStyle,
                            color: C.accentText,
                            fontWeight: fontWeights.medium,
                          }}
                        >
                          {formatTimestamp(marker().time)}
                        </Text>
                        <Text style={{ ...captionTextStyle, color: C.text }}>{marker().label}</Text>
                      </Button>
                      <Button
                        accessibilityLabel="Delete bookmark"
                        onPress={() => removeMarker(index())}
                        style={{
                          width: 16,
                          height: 16,
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                      >
                        <Icon name="close" size={10} color={C.muted} />
                      </Button>
                    </View>
                  )}
                </Each>
              </View>
            </If>
          </View>
        </If>
      </View>
    );
  };
}
