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

import type { HistoryRowAddress } from '../../../../packages/plugin-sdk/src/index.js';
import { Button, lineWidth, radius, textTooltip } from './ui';
import { tr } from './locale';
import {
  cleanup,
  createAnimatedValue,
  Easing,
  effect,
  Image,
  inputAction,
  platform,
  reduceMotion,
  Scroll,
  signal,
  Text,
  untracked,
  View,
} from 'nsh';
import { Presence } from 'nsh/base';
import type { JSX, ViewRef } from 'nsh';
import type {
  AgentAttachmentImageRead,
  AgentHistoryAttachment,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { BotTranscriptMessage } from './botTranscript';
import type { ComposerAttachments } from '../../../../packages/plugin-sdk/src/composer-view.js';

export type AttachmentFilePreview = {
  readonly sessionId: string;
  readonly source: AgentAttachmentImageRead['source'];
  readonly name: string;
  restoreFocus?(): boolean;
};

import { ImageThumbnail, type ImagePreview } from './ImageThumbnail';
import { ImageViewer } from './ImageViewer';
import { C, captionTextStyle, controlStyle, layered, motion, stateLayer, PILL } from './ui';
import { Icon } from './Icon';
import { useHost } from './host';
import { immutableAsset } from './immutableAsset';
import { openMediaInStage, type MediaPreview } from './viewers/MediaViewer';

const image = (mime: string) =>
  ['image/png', 'image/jpeg', 'image/gif', 'image/webp', 'image/avif'].includes(mime);
const playableMedia = (mime?: string, kind?: string): boolean =>
  kind === 'audio' ||
  kind === 'video' ||
  Boolean(mime?.startsWith('audio/') || mime?.startsWith('video/'));
const mediaIcon = (mime?: string, kind?: string): 'image' | 'audio' | 'video' | 'file' => {
  if (kind === 'audio' || mime?.startsWith('audio/')) return 'audio';
  if (kind === 'video' || mime?.startsWith('video/')) return 'video';
  if (kind === 'image' || (mime !== undefined && image(mime))) return 'image';
  return 'file';
};
const size = (bytes: number) =>
  bytes < 1024
    ? `${bytes} B`
    : bytes < 1024 * 1024
      ? `${Math.ceil(bytes / 1024)} KB`
      : `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
const fileTileStyle = () =>
  ({
    width: 240,
    height: 64,
    flexShrink: 0,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    paddingHorizontal: 12,
    borderWidth: lineWidth(),
    borderColor: C.line,
    borderRadius: radius(8),
    backgroundColor: C.surface,
  }) as const;
const removeStyle = () =>
  ({
    position: 'absolute',
    top: 4,
    right: 4,
    width: 24,
    height: 24,
    alignItems: 'center',
    justifyContent: 'center',
    borderRadius: radius(PILL),
    backgroundColor: C.raised,
    borderWidth: lineWidth(),
    borderColor: C.line,
  }) as const;

function FileTile(props: {
  name: string;
  bytes: number;
  mimeType?: string;
  kind?: string;
  subtitle?: string;
  padRight?: boolean;
  media?: MediaPreview;
  onOpen?(restoreFocus: () => boolean): void;
}) {
  let opener: ViewRef | undefined;
  const detail = () => props.subtitle ?? size(props.bytes);
  const content = () => (
    <>
      <Icon name={mediaIcon(props.mimeType, props.kind)} color={C.secondary} />
      <View
        style={{
          flex: 1,
          minWidth: 0,
          ...(props.padRight !== false ? { paddingRight: 24 } : {}),
          gap: 4,
        }}
      >
        <Text
          style={[
            { ...captionTextStyle, color: C.text },
            { numberOfLines: 1, textOverflow: 'ellipsis' },
          ]}
        >
          {props.name}
        </Text>
        <Text style={{ ...captionTextStyle, color: C.muted }}>{detail()}</Text>
      </View>
    </>
  );
  if (props.media) {
    const target = props.media;
    return (
      <Button
        accessibilityLabel={tr('Open attachment {name}', { name: props.name })}
        tooltip={textTooltip(() => `${props.name}\n${detail()}`)}
        onPress={inputAction(() => {
          openMediaInStage(target);
        }, target)}
        style={fileTileStyle()}
        hoverStyle={{ borderColor: C.secondary }}
        activeStyle={{ borderColor: C.text, opacity: 0.9 }}
        focusVisibleStyle={{ borderColor: C.accent }}
      >
        {content()}
      </Button>
    );
  }
  if (props.onOpen) {
    return (
      <Button
        ref={(node) => {
          opener = node;
        }}
        accessibilityLabel={tr('Open attachment {name}', { name: props.name })}
        tooltip={textTooltip(() => `${props.name}\n${detail()}`)}
        onPress={inputAction(() => props.onOpen!(() => opener?.focus() ?? false), null)}
        style={fileTileStyle()}
        hoverStyle={{ borderColor: C.secondary }}
        activeStyle={{ borderColor: C.text, opacity: 0.9 }}
        focusVisibleStyle={{ borderColor: C.accent }}
      >
        {content()}
      </Button>
    );
  }
  return (
    <View tooltip={textTooltip(() => `${props.name}\n${detail()}`)} style={fileTileStyle()}>
      {content()}
    </View>
  );
}

/** Subtle scale/fade enter for chips added after strip mount (silent on initial/restored rows). */
function DraftChipEnter(props: { animate: boolean; children: JSX.Element }) {
  const terminal = platform.idiom === 'terminal';
  if (!props.animate || terminal || reduceMotion()) {
    return <View style={{ flexShrink: 0 }}>{props.children}</View>;
  }
  const p = createAnimatedValue(0);
  void p.timing(1, {
    duration: motion.listEnter,
    easing: Easing.bezier(...motion.easeCurve),
  });
  cleanup(() => p.stop());
  return (
    <View
      style={{
        flexShrink: 0,
        opacity: p,
        transform: [{ scale: p.interpolate({ inputRange: [0, 1], outputRange: [0.94, 1] }) }],
      }}
    >
      {props.children}
    </View>
  );
}

/**
 * Coordinates strip Presence with per-chip entrance:
 * - Retains the last snapshot through exit so deleting the final chip does not collapse to 0px.
 * - Skips entrance motion when mounting an already-populated draft strip (e.g. session switch).
 * - Animates only chips added while the strip is already open, avoiding double-stacked motion.
 */
function useAttachmentStripMotion<T extends { id: string }>(files: () => readonly T[]) {
  const initial = untracked(files);
  const displayed = signal<readonly T[]>(initial);
  const animateStripEntry = signal(initial.length === 0);
  const seenIds = new Set<string>(initial.map((item) => item.id));
  const pendingChipIds = new Set<string>();
  let wasEmpty = initial.length === 0;

  effect(() => {
    const next = files();
    if (next.length === 0) {
      wasEmpty = true;
      animateStripEntry.set(true);
      seenIds.clear();
      pendingChipIds.clear();
      return;
    }
    if (wasEmpty) {
      for (const item of next) seenIds.add(item.id);
      wasEmpty = false;
    } else {
      for (const item of next) {
        if (!seenIds.has(item.id)) {
          seenIds.add(item.id);
          pendingChipIds.add(item.id);
        }
      }
    }
    displayed.set(next);
  });

  return {
    open: () => files().length > 0,
    displayed,
    animateStripEntry,
    consumeChipEnter: (id: string) => pendingChipIds.delete(id),
    onClose: () => {
      if (files().length === 0) displayed.set([]);
    },
  };
}

/** Files selected before the conversation exists, which have no upload to read back. */
export function StagedAttachments(props: {
  files: { id: string; name: string; bytes: number; imageUri: string | null }[];
  remove(id: string): void;
}) {
  const terminal = platform.idiom === 'terminal';
  const strip = useAttachmentStripMotion(() => props.files);
  return (
    <Presence
      when={strip.open()}
      onClose={strip.onClose}
      class={
        terminal
          ? undefined
          : `transition-[opacity,transform] duration-${motion.listEnter} ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none`
      }
      startingClass={terminal || !strip.animateStripEntry() ? undefined : 'opacity-0 scale-[0.98]'}
      endingClass={terminal ? undefined : `opacity-0 scale-[0.98] duration-${motion.listExit}`}
      style={[{ flexShrink: 0 }, { pointerEvents: strip.open() ? 'auto' : 'none' }]}
    >
      <Scroll horizontal accessibilityLabel={tr('Draft attachments')} style={{ flexShrink: 0 }}>
        <View style={{ flexDirection: 'row', alignItems: 'flex-start', gap: 8 }}>
          <Each of={strip.displayed()} key={(file) => file.id}>
            {(file) => {
              const original = file();
              const shouldAnimate = strip.consumeChipEnter(original.id);
              const undecodable = signal(false);
              const loaded = signal<{ width: number; height: number } | null>(null);
              const viewing = signal(false);
              let opener: ViewRef | undefined;
              const thumbnail = () => original.imageUri !== null && !undecodable();
              const view = (id: string) => {
                if (id === original.id && loaded()) viewing.set(true);
              };
              return (
                <DraftChipEnter animate={shouldAnimate}>
                  <If
                    when={thumbnail()}
                    else={<FileTile name={original.name} bytes={original.bytes} />}
                  >
                    <Button
                      ref={(node) => {
                        opener = node;
                      }}
                      accessibilityLabel={tr('Open attachment {name}', { name: original.name })}
                      tooltip={textTooltip(() => `${original.name}\n${size(original.bytes)}`)}
                      onPress={inputAction(view, original.id)}
                      style={{
                        width: 64,
                        height: 64,
                        backgroundColor: C.surface,
                        borderWidth: lineWidth(),
                        borderColor: C.line,
                        borderRadius: radius(8),
                        overflow: 'hidden',
                      }}
                      hoverStyle={{ borderColor: C.secondary }}
                      activeStyle={{ borderColor: C.text, opacity: 0.9 }}
                      focusVisibleStyle={{ borderColor: C.accent }}
                    >
                      <Image
                        src={original.imageUri!}
                        onLoad={({ size: dimensions }) => loaded.set(dimensions)}
                        onError={() => undecodable.set(true)}
                        style={[{ width: 64, height: 64 }, { objectFit: 'cover' }]}
                      />
                    </Button>
                    <If when={viewing() && loaded()}>
                      <ImageViewer
                        images={[{ uri: original.imageUri!, ...loaded()!, title: original.name }]}
                        close={() => {
                          viewing.set(false);
                          opener?.focus();
                        }}
                      />
                    </If>
                  </If>
                  <Button
                    accessibilityLabel={tr('Remove attachment {name}', { name: original.name })}
                    tooltip={textTooltip(() => tr('Remove {name}', { name: original.name }))}
                    onPress={inputAction(props.remove, original.id)}
                    style={{
                      ...removeStyle(),
                      ...(thumbnail() ? { right: undefined, left: 36 } : {}),
                    }}
                    surface="filled"
                    fill={C.raised}
                    focusVisibleStyle={{ borderColor: C.accent }}
                  >
                    <Icon name="close" color={C.secondary} />
                  </Button>
                </DraftChipEnter>
              );
            }}
          </Each>
        </View>
      </Scroll>
    </Presence>
  );
}

export function DraftAttachments(props: {
  draft: ComposerAttachments<JSX.Element>;
  preview(image: ImagePreview): void;
  openAttachment?(attachment: AttachmentFilePreview): void;
}) {
  const owner = props.draft;
  const Picker = owner.renderPicker;
  const strip = useAttachmentStripMotion(owner.files);
  return (
    <View style={{ gap: 8 }}>
      <If when={owner.picker()}>
        <View style={{ flexDirection: 'row', justifyContent: 'flex-end' }}>
          <Button
            accessibilityLabel={tr('Close attachment picker')}
            onPress={inputAction(owner.open, { owner: owner.sessionId, value: false })}
            style={{ ...controlStyle(), flexDirection: 'row', alignItems: 'center', gap: 8 }}
          >
            <Icon name="close" color={C.secondary} />
            <Text style={{ color: C.secondary }}>{tr('Close picker')}</Text>
          </Button>
        </View>
      </If>
      {/* Keep this native owner mounted. Hiding only closes its private picker;
        the original selected path and in-flight resource retain their owner. */}
      <Picker
        pathLabel={tr('Attachment path')}
        pathPlaceholder={tr('Absolute file path…')}
        uploadLabel={tr('Upload selected file')}
        uploadingLabel={tr('Uploading…')}
        visible={owner.picker()}
        disabled={owner.restoring()}
      />
      <Presence
        when={strip.open()}
        onClose={strip.onClose}
        class={
          platform.idiom === 'terminal'
            ? undefined
            : `transition-[opacity,transform] duration-${motion.listEnter} ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none`
        }
        startingClass={
          platform.idiom === 'terminal' || !strip.animateStripEntry()
            ? undefined
            : 'opacity-0 scale-[0.98]'
        }
        endingClass={
          platform.idiom === 'terminal'
            ? undefined
            : `opacity-0 scale-[0.98] duration-${motion.listExit}`
        }
        style={[{ flexShrink: 0 }, { pointerEvents: strip.open() ? 'auto' : 'none' }]}
      >
        <Scroll horizontal accessibilityLabel={tr('Draft attachments')} style={{ flexShrink: 0 }}>
          <View style={{ flexDirection: 'row', alignItems: 'flex-start', gap: 8 }}>
            <Each of={strip.displayed()} key={(file) => file.id}>
              {(file) => {
                const original = file();
                const shouldAnimate = strip.consumeChipEnter(original.id);
                const read = {
                  sessionId: owner.sessionId,
                  source: { kind: 'uploaded' as const, id: original.id },
                  offset: 0,
                };
                return (
                  <DraftChipEnter animate={shouldAnimate}>
                    <If
                      when={image(original.mimeType)}
                      else={
                        <FileTile
                          name={original.name}
                          bytes={original.bytes}
                          mimeType={original.mimeType}
                          media={
                            playableMedia(original.mimeType)
                              ? {
                                  kind: 'attachment',
                                  sessionId: owner.sessionId,
                                  source: read.source,
                                  name: original.name,
                                  mimeType: original.mimeType,
                                  bytes: original.bytes,
                                }
                              : undefined
                          }
                          onOpen={
                            !playableMedia(original.mimeType) && props.openAttachment
                              ? (restoreFocus) =>
                                  props.openAttachment!({
                                    sessionId: owner.sessionId,
                                    source: read.source,
                                    name: original.name,
                                    restoreFocus,
                                  })
                              : undefined
                          }
                        />
                      }
                    >
                      <ImageThumbnail
                        compact
                        source={{ kind: 'attachment-image', read }}
                        uri={owner.imageUri(read)}
                        label={tr('Open attachment {name}', { name: original.name })}
                        tooltip={`${original.name}\n${size(original.bytes)}`}
                        preview={props.preview}
                      />
                    </If>
                    <Button
                      accessibilityLabel={tr('Remove attachment {name}', { name: original.name })}
                      tooltip={textTooltip(() => tr('Remove {name}', { name: original.name }))}
                      onPress={inputAction(owner.remove, {
                        owner: owner.sessionId,
                        id: original.id,
                      })}
                      style={{
                        ...removeStyle(),
                        ...(image(original.mimeType) ? { right: undefined, left: 36 } : {}),
                      }}
                      surface="filled"
                      fill={C.raised}
                      focusVisibleStyle={{ borderColor: C.accent }}
                    >
                      <Icon name="close" color={C.secondary} />
                    </Button>
                  </DraftChipEnter>
                );
              }}
            </Each>
          </View>
        </Scroll>
      </Presence>
      <Each of={owner.rows()} key={(row) => row.id}>
        {(row) => (
          <View style={{ backgroundColor: C.surface, borderRadius: radius(8), padding: 8, gap: 8 }}>
            <Text style={[{ color: C.text }, { userSelect: 'text' }]}>{row().name}</Text>
            <Text
              style={{
                color:
                  row().kind === 'failed'
                    ? C.danger
                    : row().kind === 'unknown'
                      ? C.warning
                      : C.muted,
              }}
            >
              {row().kind === 'reading'
                ? tr('Reading selected file…')
                : row().kind === 'uploading'
                  ? tr('Confirming upload…')
                  : row().kind === 'unknown'
                    ? tr('Checking upload status…')
                    : tr('Upload failed')}
            </Text>
            <If when={row().error}>
              <Text style={[{ color: C.danger }, { userSelect: 'text' }]}>{row().error!}</Text>
            </If>
            <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8 }}>
              <If when={row().kind === 'failed'}>
                <Button
                  accessibilityLabel={tr('Remove failed attachment {name}', { name: row().name })}
                  onPress={inputAction(owner.remove, {
                    owner: owner.sessionId,
                    id: row().id,
                  })}
                  style={controlStyle()}
                >
                  <Text style={{ color: C.muted }}>{tr('Remove')}</Text>
                </Button>
              </If>
            </View>
          </View>
        )}
      </Each>
      <If when={owner.notice()}>
        <Text style={{ ...captionTextStyle, color: C.warning }}>{owner.notice()}</Text>
      </If>
      <If when={owner.error()}>
        <Text style={[{ color: C.danger }, { userSelect: 'text' }]}>{owner.error()}</Text>
      </If>
    </View>
  );
}

export function HistoryAttachments(props: {
  sessionId: string;
  through: number;
  position?: HistoryRowAddress;
  roomMessageId?: string;
  attachments: AgentHistoryAttachment[];
  preview(image: ImagePreview): void;
  openAttachment?(attachment: AttachmentFilePreview): void;
  userScroll(): void;
}) {
  const host = useHost();
  return (
    <Scroll
      horizontal
      onScrollIntent={props.userScroll}
      accessibilityLabel={tr('Message attachments')}
      style={{ flexShrink: 0 }}
    >
      <View style={{ flexDirection: 'row', alignItems: 'flex-start', gap: 8 }}>
        <Each
          of={props.attachments.map((attachment, index) => ({ ...attachment, index }))}
          key={(attachment) => attachment.index}
        >
          {(attachment) => {
            const original = attachment();
            const hasSource = props.position !== undefined || props.roomMessageId !== undefined;
            const attachmentSource = (): AgentAttachmentImageRead['source'] =>
              props.roomMessageId !== undefined
                ? {
                    kind: 'room' as const,
                    messageId: props.roomMessageId,
                    attachmentIndex: original.index,
                  }
                : {
                    kind: 'history' as const,
                    through: props.through,
                    position: { ...props.position! },
                    attachmentIndex: original.index,
                  };
            const HistoryImage = () => {
              const read = {
                sessionId: props.sessionId,
                offset: 0,
                source: attachmentSource(),
              };
              return (
                <ImageThumbnail
                  compact
                  source={{ kind: 'attachment-image', read }}
                  uri={host.assetUri(immutableAsset('attachment-image', read))}
                  label={tr('Open attachment {name}', { name: original.name })}
                  tooltip={`${original.name}\n${size(original.bytes)} · ${original.kind}`}
                  preview={props.preview}
                />
              );
            };
            return (
              <If
                when={image(original.mimeType) && hasSource}
                else={(() => {
                  const canPlay = playableMedia(original.mimeType, original.kind) && hasSource;
                  return (
                    <FileTile
                      name={original.name}
                      bytes={original.bytes}
                      mimeType={original.mimeType}
                      kind={original.kind}
                      subtitle={`${size(original.bytes)} · ${original.kind}`}
                      padRight={false}
                      media={
                        canPlay
                          ? {
                              kind: 'attachment',
                              sessionId: props.sessionId,
                              source: attachmentSource(),
                              name: original.name,
                              mimeType: original.mimeType,
                              bytes: original.bytes,
                            }
                          : undefined
                      }
                      onOpen={
                        !canPlay && hasSource && props.openAttachment
                          ? (restoreFocus) =>
                              props.openAttachment!({
                                sessionId: props.sessionId,
                                source: attachmentSource(),
                                name: original.name,
                                restoreFocus,
                              })
                          : undefined
                      }
                    />
                  );
                })()}
              >
                <HistoryImage />
              </If>
            );
          }}
        </Each>
      </View>
    </Scroll>
  );
}

export function ArtifactAttachments(props: {
  sessionId: string;
  attachments: Readonly<NonNullable<BotTranscriptMessage['attachments']>>;
  preview?(image: ImagePreview): void;
  openAttachment?(attachment: AttachmentFilePreview): void;
  userScroll(): void;
}) {
  const host = useHost();
  return (
    <Scroll
      horizontal
      onScrollIntent={props.userScroll}
      accessibilityLabel={tr('Message attachments')}
      style={{ flexShrink: 0 }}
    >
      <View style={{ flexDirection: 'row', alignItems: 'flex-start', gap: 8 }}>
        <Each of={[...props.attachments]} key={(attachment) => attachment.id}>
          {(attachment) => {
            const original = attachment();
            const source: AgentAttachmentImageRead['source'] = {
              kind: 'artifact',
              id: original.id,
            };
            const ArtifactImage = () => {
              const read = {
                sessionId: props.sessionId,
                offset: 0,
                source,
              };
              return (
                <ImageThumbnail
                  compact
                  source={{ kind: 'attachment-image', read }}
                  uri={host.assetUri(immutableAsset('attachment-image', read))}
                  label={tr('Open attachment {name}', { name: original.name })}
                  tooltip={`${original.name}\n${size(original.bytes)} · ${original.kind}`}
                  preview={(img) => props.preview?.(img)}
                />
              );
            };
            return (
              <If
                when={image(original.mimeType)}
                else={(() => {
                  const canPlay = playableMedia(original.mimeType, original.kind);
                  return (
                    <FileTile
                      name={original.name}
                      bytes={original.bytes}
                      mimeType={original.mimeType}
                      kind={original.kind}
                      subtitle={`${size(original.bytes)} · ${original.kind}`}
                      padRight={false}
                      media={
                        canPlay
                          ? {
                              kind: 'attachment',
                              sessionId: props.sessionId,
                              source,
                              name: original.name,
                              mimeType: original.mimeType,
                              bytes: original.bytes,
                            }
                          : undefined
                      }
                      onOpen={
                        !canPlay && props.openAttachment
                          ? (restoreFocus) =>
                              props.openAttachment!({
                                sessionId: props.sessionId,
                                source,
                                name: original.name,
                                restoreFocus,
                              })
                          : undefined
                      }
                    />
                  );
                })()}
              >
                <ArtifactImage />
              </If>
            );
          }}
        </Each>
      </View>
    </Scroll>
  );
}
