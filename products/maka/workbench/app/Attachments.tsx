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
import type { BakaTranscriptMessage } from './bakaTranscript';
import type {
  ComposerAttachments,
  ComposerUploadRow,
} from '../../../../packages/plugin-sdk/src/composer-view.js';

export type AttachmentFilePreview = {
  readonly sessionId: string;
  readonly source: AgentAttachmentImageRead['source'];
  readonly name: string;
  restoreFocus?(): boolean;
};

import { ImageThumbnail, type ImagePreview } from './ImageThumbnail';
import { ImageViewer } from './ImageViewer';
import {
  Button,
  C,
  captionTextStyle,
  controlShadow,
  controlStyle,
  fontSizes,
  fontWeights,
  isTouchIdiom,
  lineWidth,
  motion,
  PILL,
  quietFocusStyle,
  radius,
  textTooltip,
} from './ui';
import { Icon } from './Icon';
import { useHost } from './host';
import { immutableAsset } from './immutableAsset';
import { useBodyImageGallery } from './bodyImageGallery';
import { attachmentImageId, isImageAttachment } from './bodyImageGalleryCore';
import { currentWindow, isAvailable } from 'nsh/desktop';
import { openMediaInStage, type MediaPreview } from './viewers/mediaOpener';
import { desktopLeaseHost, openDesktopLeaseSystemPermissions } from './desktopLeaseHost';
import { offersSystemPermissions } from './systemPermissionsCore';

const image = isImageAttachment;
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
const fileExtension = (name: string): string => {
  const dot = name.lastIndexOf('.');
  if (dot <= 0 || dot === name.length - 1) return '';
  const ext = name.slice(dot + 1).trim();
  return ext.length > 0 && ext.length <= 6 && /^[a-z0-9]+$/iu.test(ext) ? ext.toUpperCase() : '';
};
const size = (bytes: number) =>
  bytes < 1024
    ? `${bytes} B`
    : bytes < 1024 * 1024
      ? `${Math.ceil(bytes / 1024)} KB`
      : `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
const tileHeight = () => (platform.idiom === 'terminal' ? 48 : isTouchIdiom() ? 56 : 52);
const thumbBox = () => ({ width: tileHeight(), height: tileHeight() });
const thumbBadgeSize = () => (platform.idiom === 'terminal' ? 24 : isTouchIdiom() ? 24 : 18);
const thumbCornerInset = () => (platform.idiom === 'terminal' ? 0 : 5);
const fileTileStyle = (hasRemove: boolean) =>
  ({
    minWidth: 160,
    maxWidth: 236,
    height: tileHeight(),
    flexShrink: 0,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    paddingLeft: 8,
    paddingRight: hasRemove ? 6 : 10,
    borderWidth: lineWidth(),
    borderColor: C.lineSoft,
    borderRadius: radius(10),
    backgroundColor: C.card,
  }) as const;
const thumbRemoveStyle = () =>
  ({
    position: 'absolute',
    top: 0,
    right: 0,
    width: thumbBadgeSize(),
    height: thumbBadgeSize(),
    alignItems: 'center',
    justifyContent: 'center',
    borderRadius: radius(PILL),
    backgroundColor: C.floating,
    borderWidth: lineWidth(),
    borderColor: C.line,
    ...(platform.idiom === 'terminal' ? {} : controlShadow()),
  }) as const;

function FileTile(props: {
  name: string;
  bytes: number;
  mimeType?: string;
  kind?: string;
  subtitle?: string;
  media?: MediaPreview;
  onOpen?(restoreFocus: () => boolean): void;
  onRemove?(): void;
}) {
  let opener: ViewRef | undefined;
  const detail = () => {
    if (props.subtitle) return props.subtitle;
    const ext = fileExtension(props.name);
    return ext ? `${ext} · ${size(props.bytes)}` : size(props.bytes);
  };
  const body = () => (
    <>
      {platform.idiom === 'terminal' ? (
        <Icon name={mediaIcon(props.mimeType, props.kind)} color={C.secondary} />
      ) : (
        <View
          style={{
            width: 32,
            height: 32,
            borderRadius: radius(5),
            backgroundColor: C.sheet,
            borderWidth: lineWidth(),
            borderColor: C.lineSoft,
            alignItems: 'center',
            justifyContent: 'center',
            flexShrink: 0,
          }}
        >
          <Icon name={mediaIcon(props.mimeType, props.kind)} size={15} color={C.secondary} />
        </View>
      )}
      <View
        style={{
          flexGrow: 1,
          flexShrink: 1,
          minWidth: 0,
          gap: platform.idiom === 'terminal' ? 0 : 1,
        }}
      >
        <Text
          style={[
            {
              fontSize: fontSizes.small,
              lineHeight: 16,
              fontWeight: fontWeights.medium,
              color: C.text,
            },
            { numberOfLines: 1, textOverflow: 'ellipsis' },
          ]}
        >
          {props.name}
        </Text>
        <Text
          style={[
            {
              fontSize: fontSizes.caption,
              lineHeight: platform.idiom === 'terminal' ? 16 : 14,
              color: C.muted,
            },
            { numberOfLines: 1, textOverflow: 'ellipsis' },
          ]}
        >
          {detail()}
        </Text>
      </View>
    </>
  );
  const removeBtn = () =>
    props.onRemove ? (
      <Button
        accessibilityLabel={tr('Remove attachment {name}', { name: props.name })}
        tooltip={textTooltip(() => tr('Remove {name}', { name: props.name }))}
        onPress={props.onRemove}
        style={{
          width: platform.idiom === 'terminal' ? 24 : isTouchIdiom() ? 28 : 22,
          height: platform.idiom === 'terminal' ? 16 : isTouchIdiom() ? 28 : 22,
          borderRadius: radius(PILL),
          alignItems: 'center',
          justifyContent: 'center',
          flexShrink: 0,
        }}
        focusVisibleStyle={quietFocusStyle()}
      >
        <Icon name="close" size={platform.idiom === 'terminal' ? 16 : 12} color={C.muted} />
      </Button>
    ) : null;
  if (props.onRemove && (props.media || props.onOpen)) {
    const activate = props.media
      ? inputAction(() => {
          openMediaInStage(props.media!);
        }, props.media)
      : inputAction(() => props.onOpen!(() => opener?.focus() ?? false), null);
    return (
      <View style={fileTileStyle(true)}>
        <Button
          ref={(node) => {
            opener = node;
          }}
          accessibilityLabel={tr('Open attachment {name}', { name: props.name })}
          tooltip={textTooltip(() => `${props.name}\n${detail()}`)}
          onPress={activate}
          surface="bare"
          style={{
            flex: 1,
            minWidth: 0,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
            height: '100%',
            borderRadius: radius(6),
          }}
          hoverStyle={{ opacity: 0.85 }}
          activeStyle={{ opacity: 0.72 }}
          focusVisibleStyle={quietFocusStyle()}
        >
          {body()}
        </Button>
        {removeBtn()}
      </View>
    );
  }
  if (props.media) {
    const target = props.media;
    const windowId = isAvailable && platform.idiom !== 'terminal' ? currentWindow().id : undefined;
    return (
      <Button
        accessibilityLabel={tr('Open attachment {name}', { name: props.name })}
        tooltip={textTooltip(() => `${props.name}\n${detail()}`)}
        onPress={inputAction(() => {
          openMediaInStage(target, windowId);
        }, target)}
        style={fileTileStyle(false)}
        hoverStyle={{ borderColor: C.line }}
        activeStyle={{ borderColor: C.secondary, opacity: 0.92 }}
        focusVisibleStyle={{ borderColor: C.accent }}
      >
        {body()}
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
        style={fileTileStyle(false)}
        hoverStyle={{ borderColor: C.line }}
        activeStyle={{ borderColor: C.secondary, opacity: 0.92 }}
        focusVisibleStyle={{ borderColor: C.accent }}
      >
        {body()}
      </Button>
    );
  }
  return (
    <View
      tooltip={textTooltip(() => `${props.name}\n${detail()}`)}
      style={fileTileStyle(Boolean(props.onRemove))}
    >
      {body()}
      {removeBtn()}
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
                    else={
                      <View style={{ paddingTop: thumbCornerInset() }}>
                        <FileTile
                          name={original.name}
                          bytes={original.bytes}
                          onRemove={inputAction(props.remove, original.id)}
                        />
                      </View>
                    }
                  >
                    <View
                      style={{
                        paddingTop: thumbCornerInset(),
                        paddingRight: thumbCornerInset(),
                      }}
                    >
                      <Button
                        ref={(node) => {
                          opener = node;
                        }}
                        accessibilityLabel={tr('Open attachment {name}', { name: original.name })}
                        tooltip={textTooltip(() => `${original.name}\n${size(original.bytes)}`)}
                        onPress={inputAction(view, original.id)}
                        style={{
                          ...thumbBox(),
                          backgroundColor: C.surface,
                          borderWidth: lineWidth(),
                          borderColor: C.lineSoft,
                          borderRadius: radius(10),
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
                          style={[thumbBox(), { objectFit: 'cover' }]}
                        />
                      </Button>
                      <Button
                        accessibilityLabel={tr('Remove attachment {name}', { name: original.name })}
                        tooltip={textTooltip(() => tr('Remove {name}', { name: original.name }))}
                        onPress={inputAction(props.remove, original.id)}
                        style={thumbRemoveStyle()}
                        surface="filled"
                        fill={C.floating}
                        focusVisibleStyle={{ borderColor: C.accent }}
                      >
                        <Icon
                          name="close"
                          size={platform.idiom === 'terminal' ? 16 : 10}
                          color={C.secondary}
                        />
                      </Button>
                    </View>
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
  const pickerFocused = signal(false);
  const isWeb = platform.os === 'web';
  const isTerminal = platform.idiom === 'terminal';
  const offersPermissions = (row: ComposerUploadRow) =>
    offersSystemPermissions(row, platform, desktopLeaseHost.canOpenSystemPermissions());
  const hasFooter = () =>
    owner.rows().length > 0 || Boolean(owner.notice()) || Boolean(owner.error());
  return (
    <View>
      {/* Keep this native owner mounted. Hiding only closes its private picker;
        the original selected path and in-flight resource retain their owner. */}
      <View
        onFocusIn={() => pickerFocused.set(true)}
        onFocusOut={() => pickerFocused.set(false)}
        style={
          owner.picker()
            ? isWeb
              ? {
                  flexDirection: 'row',
                  flexWrap: 'wrap',
                  alignItems: 'center',
                  gap: 6,
                  marginBottom: strip.open() || hasFooter() ? 6 : 0,
                }
              : {
                  flexDirection: 'row',
                  flexWrap: 'wrap',
                  alignItems: 'center',
                  gap: isTerminal ? 8 : 6,
                  paddingLeft: isTerminal ? 8 : 10,
                  paddingRight: 4,
                  paddingVertical: isTerminal ? 0 : 4,
                  borderRadius: radius(isTerminal ? 4 : 10),
                  backgroundColor: isTerminal ? C.background : C.card,
                  borderWidth: lineWidth(),
                  borderColor: pickerFocused() ? C.accent : C.lineSoft,
                  marginBottom: strip.open() || hasFooter() ? 6 : 0,
                }
            : {}
        }
      >
        <If when={owner.picker() && !isWeb}>
          <Icon name="paperclip" size={isTerminal ? 16 : 14} color={C.muted} />
        </If>
        <View
          style={
            owner.picker() && !isWeb
              ? {
                  flexGrow: 1,
                  flexShrink: 1,
                  flexBasis: isTerminal ? 120 : 180,
                  minWidth: 0,
                }
              : {}
          }
        >
          <Picker
            pathLabel={tr('Attachment path')}
            pathPlaceholder={tr('Absolute file path…')}
            uploadLabel={tr('Upload selected file')}
            uploadingLabel={tr('Uploading…')}
            visible={owner.picker()}
            disabled={owner.restoring()}
          />
        </View>
        <If when={owner.picker()}>
          <Button
            accessibilityLabel={tr('Close attachment picker')}
            tooltip={textTooltip(() => tr('Close picker'))}
            onPress={inputAction(owner.open, { owner: owner.sessionId, value: false })}
            style={{
              width: isTerminal ? 24 : isTouchIdiom() ? 32 : 24,
              height: isTerminal ? 16 : isTouchIdiom() ? 32 : 24,
              borderRadius: radius(isTerminal ? 4 : PILL),
              alignItems: 'center',
              justifyContent: 'center',
              marginLeft: isWeb ? 0 : 'auto',
              flexShrink: 0,
            }}
          >
            <Icon name="close" size={isTerminal ? 16 : 13} color={C.muted} />
          </Button>
        </If>
      </View>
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
        style={[
          {
            flexShrink: 0,
            marginBottom: owner.rows().length > 0 || owner.notice() || owner.error() ? 6 : 0,
          },
          { pointerEvents: strip.open() ? 'auto' : 'none' },
        ]}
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
                const removeAction = inputAction(owner.remove, {
                  owner: owner.sessionId,
                  id: original.id,
                });
                return (
                  <DraftChipEnter animate={shouldAnimate}>
                    <If
                      when={image(original.mimeType)}
                      else={
                        <View style={{ paddingTop: thumbCornerInset() }}>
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
                            onRemove={removeAction}
                          />
                        </View>
                      }
                    >
                      <View
                        style={{
                          paddingTop: thumbCornerInset(),
                          paddingRight: thumbCornerInset(),
                        }}
                      >
                        <ImageThumbnail
                          compact
                          box={thumbBox()}
                          source={{ kind: 'attachment-image', read }}
                          uri={owner.imageUri(read)}
                          title={original.name}
                          label={tr('Open attachment {name}', { name: original.name })}
                          tooltip={`${original.name}\n${size(original.bytes)}`}
                          preview={props.preview}
                        />
                        <Button
                          accessibilityLabel={tr('Remove attachment {name}', {
                            name: original.name,
                          })}
                          tooltip={textTooltip(() => tr('Remove {name}', { name: original.name }))}
                          onPress={removeAction}
                          style={thumbRemoveStyle()}
                          surface="filled"
                          fill={C.floating}
                          focusVisibleStyle={{ borderColor: C.accent }}
                        >
                          <Icon
                            name="close"
                            size={platform.idiom === 'terminal' ? 16 : 10}
                            color={C.secondary}
                          />
                        </Button>
                      </View>
                    </If>
                  </DraftChipEnter>
                );
              }}
            </Each>
          </View>
        </Scroll>
      </Presence>
      <If when={hasFooter()}>
        <View style={{ gap: 6 }}>
          <Each of={owner.rows()} key={(row) => row.id}>
            {(row) => (
              <View
                style={{
                  backgroundColor: C.card,
                  borderWidth: lineWidth(),
                  borderColor: C.lineSoft,
                  borderRadius: radius(8),
                  paddingHorizontal: 10,
                  paddingVertical: 6,
                  gap: 4,
                }}
              >
                <View
                  style={{
                    flexDirection: 'row',
                    flexWrap: 'wrap',
                    alignItems: 'center',
                    justifyContent: 'space-between',
                    gap: 8,
                  }}
                >
                  <Text
                    style={[
                      {
                        fontSize: fontSizes.small,
                        lineHeight: 16,
                        fontWeight: fontWeights.medium,
                        color: C.text,
                        flexGrow: 1,
                        flexShrink: 1,
                        minWidth: 120,
                      },
                      { userSelect: 'text', numberOfLines: 1, textOverflow: 'ellipsis' },
                    ]}
                  >
                    {row().name}
                  </Text>
                  <Text
                    style={{
                      fontSize: fontSizes.caption,
                      lineHeight: 16,
                      flexShrink: 0,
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
                </View>
                <If when={row().error}>
                  <Text
                    style={[
                      { fontSize: fontSizes.caption, lineHeight: 16, color: C.danger },
                      { userSelect: 'text' },
                    ]}
                  >
                    {offersPermissions(row()) ? tr('permissionSettings.fileDenied') : row().error!}
                  </Text>
                </If>
                <If when={row().kind === 'failed'}>
                  <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
                    <If when={offersPermissions(row())}>
                      <Button
                        accessibilityLabel={tr('desktopLeases.openSystemPermissions')}
                        onPress={openDesktopLeaseSystemPermissions}
                        style={controlStyle()}
                      >
                        <Text style={{ color: C.text }}>
                          {tr('desktopLeases.openSystemPermissions')}
                        </Text>
                      </Button>
                    </If>
                    <Button
                      accessibilityLabel={tr('Remove failed attachment {name}', {
                        name: row().name,
                      })}
                      onPress={inputAction(owner.remove, {
                        owner: owner.sessionId,
                        id: row().id,
                      })}
                      style={controlStyle()}
                    >
                      <Text style={{ color: C.muted }}>{tr('Remove')}</Text>
                    </Button>
                  </View>
                </If>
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
      </If>
    </View>
  );
}

export function HistoryAttachments(props: {
  sessionId: string;
  through: number;
  position?: HistoryRowAddress;
  roomMessageId?: string;
  messageKey?: string;
  galleryOwner?: string | (() => string | undefined);
  attachments: AgentHistoryAttachment[];
  preview(image: ImagePreview): void;
  openAttachment?(attachment: AttachmentFilePreview): void;
  userScroll(): void;
}) {
  const host = useHost();
  const gallery = useBodyImageGallery();
  const resolveGalleryOwner = () =>
    typeof props.galleryOwner === 'function' ? props.galleryOwner() : props.galleryOwner;
  const hasSource = () => props.position !== undefined || props.roomMessageId !== undefined;
  const sourceIdentity = () => {
    if (props.roomMessageId !== undefined) return 'room:' + props.roomMessageId;
    if (props.messageKey !== undefined) return 'msg:' + props.messageKey;
    if (props.position !== undefined) {
      const p = props.position;
      if (p.kind === 'live') return `live:${p.sequence}:${p.fact}:${p.itemIndex}`;
      if (p.kind === 'snapshot') return `snap:${p.snapshot}:${p.sequence}:${p.fact}:${p.itemIndex}`;
      return `imp:${p.snapshot}:${p.messageOrdinal}:${p.partOrdinal}`;
    }
    return 'session:' + props.sessionId;
  };
  return (
    <Scroll
      horizontal
      onScrollIntent={props.userScroll}
      accessibilityLabel={tr('Message attachments')}
      style={{ flexShrink: 0, maxWidth: '100%' }}
    >
      <View style={{ flexDirection: 'row', alignItems: 'flex-end', gap: 8 }}>
        <Each
          of={props.attachments.map((attachment, index) => ({
            ...attachment,
            index,
            sourceKey: sourceIdentity(),
          }))}
          key={(attachment) =>
            `${props.sessionId}\0${attachment.sourceKey}:${attachment.index}:${attachment.name}:${attachment.bytes}:${attachment.mimeType}:${attachment.kind}`
          }
        >
          {(attachment) => {
            const attachmentSource = (): AgentAttachmentImageRead['source'] =>
              props.roomMessageId !== undefined
                ? {
                    kind: 'room' as const,
                    messageId: props.roomMessageId,
                    attachmentIndex: attachment().index,
                  }
                : {
                    kind: 'history' as const,
                    through: props.through,
                    position: { ...props.position! },
                    attachmentIndex: attachment().index,
                  };
            const HistoryImage = () => {
              const read = () => ({
                sessionId: props.sessionId,
                offset: 0,
                source: attachmentSource(),
              });
              const ownerToken = {};
              let reportedId: string | null = null;
              cleanup(() => {
                if (reportedId) gallery?.clearLoaded(reportedId, ownerToken);
                reportedId = null;
              });
              const previewAttachment = (previewed: ImagePreview) => {
                const owner = resolveGalleryOwner();
                const galleryId =
                  gallery && owner ? attachmentImageId(owner, attachment().index) : undefined;
                if (gallery && galleryId) {
                  if (reportedId && reportedId !== galleryId) {
                    gallery.clearLoaded(reportedId, ownerToken);
                  }
                  reportedId = galleryId;
                  gallery.reportLoaded(
                    galleryId,
                    {
                      uri: previewed.uri,
                      width: previewed.width,
                      height: previewed.height,
                    },
                    ownerToken,
                  );
                }
                const resolveGallery =
                  gallery && galleryId
                    ? () => {
                        gallery.reportLoaded(
                          galleryId,
                          {
                            uri: previewed.uri,
                            width: previewed.width,
                            height: previewed.height,
                          },
                          ownerToken,
                        );
                        const acquired = gallery.acquire(galleryId);
                        if (!acquired) gallery.clearLoaded(galleryId, ownerToken);
                        return acquired;
                      }
                    : undefined;
                props.preview(resolveGallery ? { ...previewed, resolveGallery } : previewed);
              };
              return (
                <ImageThumbnail
                  compact
                  source={{ kind: 'attachment-image', read: read() }}
                  uri={host.assetUri(immutableAsset('attachment-image', read()))}
                  title={attachment().name}
                  label={tr('Open attachment {name}', { name: attachment().name })}
                  tooltip={`${attachment().name}\n${size(attachment().bytes)}`}
                  preview={previewAttachment}
                />
              );
            };
            const canPlay = () =>
              playableMedia(attachment().mimeType, attachment().kind) && hasSource();
            return (
              <If
                when={image(attachment().mimeType, attachment().kind) && hasSource()}
                else={
                  <FileTile
                    name={attachment().name}
                    bytes={attachment().bytes}
                    mimeType={attachment().mimeType}
                    kind={attachment().kind}
                    media={
                      canPlay()
                        ? {
                            kind: 'attachment',
                            sessionId: props.sessionId,
                            source: attachmentSource(),
                            name: attachment().name,
                            mimeType: attachment().mimeType,
                            bytes: attachment().bytes,
                          }
                        : undefined
                    }
                    onOpen={
                      !canPlay() && hasSource() && props.openAttachment
                        ? (restoreFocus) =>
                            props.openAttachment!({
                              sessionId: props.sessionId,
                              source: attachmentSource(),
                              name: attachment().name,
                              restoreFocus,
                            })
                        : undefined
                    }
                  />
                }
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
  galleryOwner?: string | (() => string | undefined);
  attachments: Readonly<NonNullable<BakaTranscriptMessage['attachments']>>;
  preview?(image: ImagePreview): void;
  openAttachment?(attachment: AttachmentFilePreview): void;
  userScroll(): void;
}) {
  const host = useHost();
  const gallery = useBodyImageGallery();
  const resolveGalleryOwner = () =>
    typeof props.galleryOwner === 'function' ? props.galleryOwner() : props.galleryOwner;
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
              const ownerToken = {};
              let reportedId: string | null = null;
              cleanup(() => {
                if (reportedId) gallery?.clearLoaded(reportedId, ownerToken);
                reportedId = null;
              });
              const previewArtifact = (previewed: ImagePreview) => {
                const owner = resolveGalleryOwner();
                const galleryId =
                  gallery && owner ? attachmentImageId(owner, original.id) : undefined;
                if (gallery && galleryId) {
                  if (reportedId && reportedId !== galleryId) {
                    gallery.clearLoaded(reportedId, ownerToken);
                  }
                  reportedId = galleryId;
                  gallery.reportLoaded(
                    galleryId,
                    {
                      uri: previewed.uri,
                      width: previewed.width,
                      height: previewed.height,
                    },
                    ownerToken,
                  );
                }
                const resolveGallery =
                  gallery && galleryId
                    ? () => {
                        gallery.reportLoaded(
                          galleryId,
                          {
                            uri: previewed.uri,
                            width: previewed.width,
                            height: previewed.height,
                          },
                          ownerToken,
                        );
                        const acquired = gallery.acquire(galleryId);
                        if (!acquired) gallery.clearLoaded(galleryId, ownerToken);
                        return acquired;
                      }
                    : undefined;
                if (props.preview) {
                  props.preview(resolveGallery ? { ...previewed, resolveGallery } : previewed);
                  return;
                }
                if (gallery && galleryId) {
                  gallery.open(galleryId, previewed.restoreFocus);
                }
              };
              return (
                <ImageThumbnail
                  compact
                  box={thumbBox()}
                  source={{ kind: 'attachment-image', read }}
                  uri={host.assetUri(immutableAsset('attachment-image', read))}
                  title={original.name}
                  label={tr('Open attachment {name}', { name: original.name })}
                  tooltip={`${original.name}\n${size(original.bytes)} · ${original.kind}`}
                  preview={previewArtifact}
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
