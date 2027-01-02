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

import { iosAttachments } from 'maka/host';
import {
  platform,
  computed,
  fontScale,
  Image,
  resource,
  Scroll,
  signal,
  Text,
  View,
  token,
  type JSX,
} from 'nsh';
import { ContextMenu, type MenuButtonItem } from 'nsh/base';
import { formatCount, tr } from '../../locale';
import {
  sourceKey,
  type AgentAttachmentImageSource,
  type AttachmentPreview,
} from '../../state/attachmentPreview';
import {
  isPreviewableImage,
  isVideo,
  type AttachmentComposer,
  type AttachmentInfo,
  type DraftAttachment,
  type ReadyAttachment,
} from '../../state/attachments';
import { canThumbnail } from '../../state/documentPreview';
import { showToast } from '../../state/hostPool';
import { largePhoneText, spacing, type } from '../../theme/tokens';
import { Button, glassContentPressStyle, glassSurfaceStyle, Icon } from '../../ui';
import { fitReplyImage } from './replyGallery';

const attachmentStripHeight = 56;
const attachmentStripGap = 8;

export function attachmentStripReserve() {
  const textHeight = fontScale() * (type.footnote.lineHeight + type.caption.lineHeight);
  return Math.max(attachmentStripHeight, textHeight + 2 * spacing.hairline) + attachmentStripGap;
}

export function sizeLabel(bytes: number) {
  const rounded = (unit: number) => formatCount(Math.round((bytes / unit) * 10) / 10);
  if (bytes >= 1024 ** 2) return tr('{size} MiB', { size: rounded(1024 ** 2) });
  if (bytes >= 1024) return tr('{size} KiB', { size: rounded(1024) });
  return tr('{size} B', { size: formatCount(bytes) });
}

function status(item: DraftAttachment): string {
  if (item.kind === 'captureFailed')
    return item.tooLarge ? tr('Exceeds 16 MiB') : tr('Invalid file');
  if ('media' in item)
    return item.kind === 'encodeFailed'
      ? tr('Could not compress video')
      : item.video
        ? tr('Compressing…')
        : tr('Preparing…');
  if (item.kind === 'ready') return tr('Uploaded');
  if (item.kind === 'uploading') {
    switch (item.phase) {
      case 'confirming':
        return tr('Confirming upload…');
      case 'uploading':
        return tr('Uploading…');
      case 'waiting':
        return tr('Waiting to upload');
    }
  }
  switch (item.reason) {
    case 'memory':
      return tr('Memory full');
    case 'too_large':
      return tr('Exceeds 16 MiB');
    case 'unconfirmed':
      return tr('Could not confirm upload');
    case 'invalid_file':
      return tr('Invalid file');
    case 'closed':
      return tr('Upload closed');
    case 'archived':
      return tr('Conversation archived');
    case 'not_submitted':
      return tr('Upload did not start');
  }
}

export function attachmentPickerItems(composer: AttachmentComposer): MenuButtonItem[] {
  const disabled = !composer.canPick();
  const items: MenuButtonItem[] = [
    {
      id: 'photos',
      label: platform.os === 'android' ? tr('Photos') : tr('Photos and videos'),
      icon: 'photo.on.rectangle',
      disabled,
    },
    {
      id: 'camera',
      label: platform.os === 'android' ? tr('Take a photo') : tr('Take a photo or video'),
      icon: 'camera',
      disabled,
    },
    { id: 'files', label: tr('Files'), icon: 'doc', disabled },
  ];
  if (composer.scanAvailable()) {
    items.push({ id: 'scan', label: tr('Scan Documents'), icon: 'doc.viewfinder', disabled });
  }
  return items;
}

export function AttachmentGlyph(props: { mimeType: string; failed?: boolean }) {
  return (
    <Icon
      name={
        props.failed
          ? 'warning'
          : isVideo(props.mimeType)
            ? 'play'
            : props.mimeType.startsWith('image/')
              ? 'photo'
              : 'file'
      }
      color={token(props.failed ? 'glass-destructive' : 'glass-foreground')}
      size={18}
    />
  );
}

function durationLabel(seconds: number) {
  const time = Math.max(1, Math.round(seconds));
  return Math.floor(time / 60) + ':' + String(time % 60).padStart(2, '0');
}

export function AttachmentMenu(props: {
  disabled?: boolean;
  name: string;
  detail?: string;
  identity?: string;
  image?: string;
  file?:
    | { url: string; name: string; draft?: { issue?: string; add(): void } }
    | { path: string; share: (path: string) => void };
  open: () => void;
  children: JSX.Element;
}) {
  const items = () => {
    const list: MenuButtonItem[] = [
      { id: 'open', label: tr('Preview {name}', { name: props.name }), icon: 'eye' },
    ];
    const file = props.file;
    if (file) {
      list.push({ id: 'share', label: tr('Share or save'), icon: 'square.and.arrow.up' });
      if ('draft' in file && file.draft)
        list.push({
          id: 'draft',
          label: file.draft.issue ?? tr('Add to draft for editing'),
          disabled: !!file.draft.issue,
          icon: 'plus',
        });
    }
    return list;
  };
  // UIKit finishes dismissing before it reports the choice. Don't act on
  // a replacement file if the row changed while the menu was up.
  const fileKey = () => {
    const file = props.file;
    return file && ('path' in file ? file.path : file.url);
  };
  const identity = () => props.identity ?? fileKey();
  let shown: { name: string; key?: string } | undefined;
  const select = ({ id }: { id: string }) => {
    const file = props.file;
    if (
      props.disabled ||
      !shown ||
      shown.key !== identity() ||
      (!props.identity && shown.name !== props.name)
    )
      return;
    if (id === 'open') return props.open();
    if (!file) return;
    if ('path' in file) {
      if (id === 'share') file.share(file.path);
      return;
    }
    if (id === 'draft') file.draft?.add();
    if (id === 'share')
      void iosAttachments
        .share(file.url, file.name)
        .catch(() => showToast(tr('Could not share attachment')));
  };
  return (
    <ContextMenu
      disabled={props.disabled}
      items={items()}
      onSelect={select}
      onOpen={() => {
        shown = { name: props.name, key: identity() };
      }}
      onPreviewPress={() => select({ id: 'open' })}
      trigger={props.children}
      preview={
        <View style={{ width: 276, padding: 16, gap: 6, backgroundColor: token('surface') }}>
          <If when={props.image}>
            {(url) => (
              <Image
                src={url()}
                accessibilityLabel={props.name}
                style={{ width: '100%', height: 220, objectFit: 'contain' }}
              />
            )}
          </If>
          <Text
            style={{
              ...type.body,
              color: token('foreground'),
              numberOfLines: 3,
              textOverflow: 'ellipsis',
            }}
          >
            {props.name}
          </Text>
          <If when={props.detail}>
            {(detail) => (
              <Text style={{ ...type.caption, color: token('muted-foreground') }}>{detail()}</Text>
            )}
          </If>
        </View>
      }
    />
  );
}

let nextPreviewSource = 0;

function AttachmentRow(props: {
  item: DraftAttachment;
  composer: AttachmentComposer;
  onPreview: (item: DraftAttachment, zoomSource?: string) => void;
  sheet?: boolean;
}) {
  const item = () => props.item;
  const source = 'draft-attachment-' + ++nextPreviewSource;
  const label = () => item().info.name;
  const size = () => (item().info.bytes ? sizeLabel(item().info.bytes) : '');
  const detail = () => status(item());
  const showStatusOnly = () => {
    const entry = item();
    return (
      (entry.kind === 'failed' && (entry.reason === 'memory' || entry.reason === 'too_large')) ||
      (entry.kind === 'captureFailed' && entry.tooLarge)
    );
  };
  const preview = () =>
    item().video?.thumbnail ??
    (isPreviewableImage(item().info.mimeType) ? item().local?.url : undefined);
  const sharing = signal(false);
  const recording = () => {
    const entry = item();
    if (
      (entry.kind === 'captureFailed' || entry.kind === 'encodeFailed') &&
      entry.picker === 'camera'
    )
      return entry.media;
  };
  const shareRecording = async () => {
    const media = recording();
    if (!media || sharing()) return;
    sharing.set(true);
    try {
      await media.shareOriginal();
    } catch (cause) {
      console.warn('Could not share recording', cause);
      showToast(tr('Could not share attachment'));
    } finally {
      sharing.set(false);
    }
  };
  const action = () => {
    const entry = item();
    if (entry.kind === 'encodeFailed') return 'retry';
    return entry.kind === 'failed' && entry.action !== 'remove' ? entry.action : null;
  };
  const buttonStyle = {
    minHeight: 44,
    minWidth: 44,
    alignItems: 'center',
    justifyContent: 'center',
    borderRadius: 8,
    paddingHorizontal: 4,
  } as const;
  const canPreview = () => item().local !== undefined || item().kind === 'ready';
  const zoomSource = () => (!props.sheet && canPreview() ? source : undefined);
  const open = () => props.onPreview(item(), zoomSource());
  const file = () => {
    const url = item().local?.url;
    if (url) return { url, name: label() };
  };
  const summaryStyle = {
    minWidth: 0,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
  } as const;
  const summary = () => (
    <>
      <If
        when={preview()}
        else={<AttachmentGlyph mimeType={item().info.mimeType} failed={item().kind === 'failed'} />}
      >
        {(url) => (
          <View
            sharedElement={item().video ? zoomSource() : undefined}
            style={{ width: 48, height: 44, borderRadius: 8, overflow: 'hidden' }}
          >
            <Image
              sharedElement={item().video ? undefined : zoomSource()}
              src={url()}
              style={{ width: 48, height: 44, objectFit: item().video ? 'cover' : 'contain' }}
            />
            <If when={item().video}>
              {(video) => (
                <View
                  style={{
                    position: 'absolute',
                    right: 2,
                    bottom: 2,
                    paddingHorizontal: 4,
                    borderRadius: 4,
                    backgroundColor: token('image-viewer-glass'),
                  }}
                >
                  <Text style={{ ...type.caption, color: token('image-viewer-foreground') }}>
                    {durationLabel(video().duration)}
                  </Text>
                </View>
              )}
            </If>
          </View>
        )}
      </If>
      <View style={{ flex: 1, minWidth: 0 }}>
        <Text
          style={{
            ...type.footnote,
            color: token('glass-foreground'),
            numberOfLines: 1,
            textOverflow: 'ellipsis',
          }}
        >
          {label()}
        </Text>
        <Text
          style={{
            ...type.caption,
            color: token('glass-foreground'),
            numberOfLines: showStatusOnly() ? undefined : 1,
          }}
        >
          {!showStatusOnly() && size() ? size() + ' · ' : ''}
          {detail()}
        </Text>
      </View>
    </>
  );
  return (
    <View
      testID="chat-draft-attachment"
      sharedElement={preview() ? undefined : zoomSource()}
      style={{
        ...glassSurfaceStyle(16),
        width: props.sheet ? '100%' : 292,
        minHeight: attachmentStripHeight,
        flexShrink: 0,
        flexDirection: 'row',
        alignItems: 'center',
        paddingLeft: 8,
        paddingRight: 6,
        gap: 6,
      }}
    >
      <If
        when={canPreview()}
        else={
          <View
            role="text"
            accessibilityLabel={tr('{name}, {size}, {status}', {
              name: label(),
              size: size(),
              status: detail(),
            })}
            style={{ ...summaryStyle, flex: 1 }}
          >
            {summary()}
          </View>
        }
      >
        <View style={{ flex: 1, minWidth: 0 }}>
          <AttachmentMenu
            name={label()}
            detail={size()}
            image={preview()}
            open={open}
            file={file()}
          >
            <Button
              accessibilityLabel={tr('Preview {name}', { name: label() })}
              accessibilityHint={[size(), detail()].filter(Boolean).join(' · ')}
              onPress={open}
              activeStyle={glassContentPressStyle()}
              style={{ ...summaryStyle, minHeight: 44, borderRadius: 8 }}
            >
              {summary()}
            </Button>
          </AttachmentMenu>
        </View>
      </If>
      <If when={recording()}>
        <Button
          ios={{ largeContentSymbol: 'square.and.arrow.up' }}
          accessibilityLabel={tr('Share or save')}
          disabled={sharing()}
          onPress={() => void shareRecording()}
          style={buttonStyle}
          activeStyle={glassContentPressStyle()}
        >
          <Icon name="share" color={token('glass-foreground')} size={18} />
        </Button>
      </If>
      <If when={action()}>
        {(action) => (
          <Button
            accessibilityLabel={tr(
              action() === 'retry' ? 'Retry upload of {name}' : 'Choose a replacement for {name}',
              { name: label() },
            )}
            disabled={action() === 'pick' && !props.composer.canReplace()}
            onPress={() => props.composer.recover(item().key)}
            ios={{
              largeContentSymbol: largePhoneText()
                ? action() === 'retry'
                  ? 'arrow.clockwise'
                  : 'folder'
                : undefined,
            }}
            style={{ ...buttonStyle, maxWidth: largePhoneText() ? 44 : 104 }}
            activeStyle={glassContentPressStyle()}
          >
            <If
              when={largePhoneText()}
              else={
                <Text style={{ ...type.caption, color: token('glass-foreground') }}>
                  {action() === 'retry' ? tr('Retry') : tr('Choose again')}
                </Text>
              }
            >
              <Icon
                name={action() === 'retry' ? 'refresh' : 'folder'}
                color={token('glass-foreground')}
                size={18}
              />
            </If>
          </Button>
        )}
      </If>
      <Button
        ios={{ largeContentSymbol: 'xmark' }}
        accessibilityLabel={tr('Remove {name}', { name: label() })}
        onPress={() => props.composer.remove(item().key)}
        style={{
          width: 44,
          height: 44,
          borderRadius: 22,
          alignItems: 'center',
          justifyContent: 'center',
        }}
        activeStyle={glassContentPressStyle()}
      >
        <Icon name="close" color={token('glass-muted')} size={14} />
      </Button>
    </View>
  );
}

export function AttachmentStrip(props: {
  composer: AttachmentComposer;
  onPreview: (item: DraftAttachment, zoomSource?: string) => void;
  sheet?: boolean;
}) {
  const rows = () => (
    <Each of={props.composer.items()} key={(item) => item.key}>
      {(item) => (
        <AttachmentRow
          item={item()}
          composer={props.composer}
          onPreview={props.onPreview}
          sheet={props.sheet}
        />
      )}
    </Each>
  );
  return (
    <If
      when={props.sheet}
      else={
        <Scroll
          testID="chat-attachment-strip"
          horizontal
          scrollbar={false}
          keyboardShouldPersistTaps="handled"
          style={{
            minHeight: attachmentStripHeight,
            flexGrow: 0,
            marginBottom: attachmentStripGap,
          }}
        >
          <View style={{ flexDirection: 'row', gap: 8 }}>{rows()}</View>
        </Scroll>
      }
    >
      <View style={{ gap: 8 }}>{rows()}</View>
    </If>
  );
}

export type OnAttachmentPreview = {
  cachedUrl: AttachmentPreview['cachedUrl'];
  open(
    info: AttachmentInfo,
    source: AgentAttachmentImageSource,
    zoomSource: string | undefined,
    items: readonly AttachmentInfo[],
  ): void;
  duration(source: AgentAttachmentImageSource): Promise<number | undefined> | undefined;
};

const chipStyle = {
  flexDirection: 'row',
  alignItems: 'center',
  maxWidth: '100%',
  gap: 6,
  borderRadius: 8,
  padding: 6,
} as const;

export function HistoryAttachments<T extends AttachmentInfo>(props: {
  items: readonly T[];
  source: (item: T, index: number) => AgentAttachmentImageSource | undefined;
  onPreview?: OnAttachmentPreview;
  sheet?: boolean;
  thumbnails?: {
    side: 'sent' | 'reply';
    visible: boolean;
    inlineAttachment: AttachmentPreview['inlineAttachment'];
  };
}) {
  const alignment = () =>
    props.thumbnails?.side === 'sent' ? ('flex-end' as const) : ('flex-start' as const);
  const isThumbnail = (item: T, index: number) =>
    !!props.thumbnails && !!props.onPreview && !!props.source(item, index) && canThumbnail(item);
  const hasImages = computed(() => props.items.some(isThumbnail));
  const multipleImages = computed(() => {
    let count = 0;
    return props.items.some((item, index) => isThumbnail(item, index) && ++count > 1);
  });
  return (
    <If when={props.items.length}>
      <View
        style={{
          maxWidth: props.thumbnails ? '100%' : undefined,
          gap: 4,
          alignItems: alignment(),
        }}
      >
        <If when={hasImages()}>
          <View
            style={
              multipleImages()
                ? {
                    flexDirection: 'row',
                    flexWrap: 'wrap',
                    justifyContent: alignment(),
                    maxWidth: 212,
                    gap: 4,
                  }
                : { alignItems: alignment(), gap: 4 }
            }
          >
            <Each of={props.items}>
              {(item, index) => (
                <If when={isThumbnail(item(), index())}>
                  <HistoryImage
                    item={item()}
                    source={props.source(item(), index())!}
                    visible={props.thumbnails!.visible}
                    multiple={multipleImages()}
                    inlineAttachment={props.thumbnails!.inlineAttachment}
                    cachedUrl={() =>
                      props.onPreview!.cachedUrl(item(), props.source(item(), index())!)
                    }
                    open={(zoom) =>
                      props.onPreview!.open(
                        item(),
                        props.source(item(), index())!,
                        zoom,
                        props.items,
                      )
                    }
                  />
                </If>
              )}
            </Each>
          </View>
        </If>
        <Each of={props.items}>
          {(item, index) => {
            const source = () => props.source(item(), index());
            const stacked = () =>
              !!props.thumbnails && (isVideo(item().mimeType) || fontScale() > 1.3);
            return (
              <If when={!isThumbnail(item(), index())}>
                <If
                  when={props.onPreview && source()}
                  else={<AttachmentChip item={item()} stacked={stacked()} />}
                >
                  {(location) => (
                    <AttachmentChip
                      item={item()}
                      stacked={stacked()}
                      sheet={props.sheet}
                      onPress={(source) =>
                        props.onPreview!.open(item(), location(), source, props.items)
                      }
                      duration={() => props.onPreview!.duration(location())}
                      cachedUrl={() => props.onPreview!.cachedUrl(item(), location())}
                    />
                  )}
                </If>
              </If>
            );
          }}
        </Each>
      </View>
    </If>
  );
}

function HistoryImage(props: {
  item: AttachmentInfo;
  source: AgentAttachmentImageSource;
  visible: boolean;
  multiple: boolean;
  inlineAttachment: AttachmentPreview['inlineAttachment'];
  cachedUrl: () => string | undefined;
  open: (zoom?: string) => void;
}) {
  const address = computed(
    () => (props.visible ? { source: props.source, info: props.item } : undefined),
    {
      equals: (a, b) =>
        a === b ||
        (!!a &&
          !!b &&
          JSON.stringify(a.source) === JSON.stringify(b.source) &&
          a.info.mimeType === b.info.mimeType &&
          a.info.bytes === b.info.bytes),
    },
  );
  const { image: loaded, failed: downloadFailed } = props.inlineAttachment(address);
  const zoom = 'chat-attachment-' + ++nextPreviewSource;
  const failed = signal<string>();
  const url = () => (loaded()?.url !== failed() ? loaded()?.url : undefined);
  const zoomSource = () => (url() ? zoom : undefined);
  const size = () => {
    const image = loaded()?.size;
    if (props.multiple) return { width: 104, height: 104 };
    const fitted = image && fitReplyImage(image, image.width < image.height ? 132 : 240, 220);
    return fitted ?? { width: 180, height: 120 };
  };
  const file = () => {
    const value = url();
    if (value && props.cachedUrl() === value) return { url: value, name: props.item.name };
  };
  return (
    <AttachmentMenu
      name={props.item.name}
      detail={sizeLabel(props.item.bytes)}
      identity={JSON.stringify(sourceKey(props.source, false))}
      image={url()}
      file={file()}
      open={() => props.open(zoomSource())}
    >
      <Button
        testID="chat-history-image"
        accessibilityLabel={tr('Preview {name}', { name: props.item.name })}
        onPress={() => props.open(zoomSource())}
        style={{
          ...size(),
          minWidth: 44,
          minHeight: 44,
          maxWidth: '100%',
          overflow: 'hidden',
          borderRadius: props.multiple ? 10 : 18,
          borderCurve: 'continuous',
          borderWidth: 0.5,
          borderColor: token('glass-border'),
          backgroundColor: token('inline-card'),
          alignItems: 'center',
          justifyContent: 'center',
        }}
      >
        <If
          when={url()}
          else={
            <View style={{ alignItems: 'center', gap: 4, paddingHorizontal: 8 }}>
              <If when={downloadFailed() || (!!failed() && failed() === loaded()?.url)}>
                <AttachmentGlyph mimeType={props.item.mimeType} failed />
              </If>
              <Text
                style={{
                  ...type.footnote,
                  color: token('glass-foreground'),
                  numberOfLines: 2,
                  textAlign: 'center',
                  textOverflow: 'ellipsis',
                }}
              >
                {props.item.name}
              </Text>
            </View>
          }
        >
          {(url) => (
            <Image
              sharedElement={zoomSource()}
              src={url()}
              accessibilityLabel={props.item.name}
              onError={({ message }) => {
                console.warn('Could not display attachment image', message);
                failed.set(url());
              }}
              style={{
                width: '100%',
                height: '100%',
                objectFit: props.multiple ? 'cover' : 'contain',
                pointerEvents: 'none',
              }}
            />
          )}
        </If>
      </Button>
    </AttachmentMenu>
  );
}

export function UploadedAttachments(props: {
  items: readonly ReadyAttachment[];
  onPreview: OnAttachmentPreview;
  sheet?: boolean;
}) {
  return (
    <HistoryAttachments
      items={props.items}
      sheet={props.sheet}
      source={(item) => ({ kind: 'uploaded', id: item.id })}
      onPreview={props.onPreview}
    />
  );
}

function AttachmentChip(props: {
  stacked: boolean;
  item: AttachmentInfo;
  sheet?: boolean;
  onPress?: (source?: string) => void;
  cachedUrl?: () => string | undefined;
  duration?: () => Promise<number | undefined> | undefined;
}) {
  const file = () => {
    const url = props.cachedUrl?.();
    if (url) return { url, name: props.item.name };
  };
  const source = 'chat-attachment-' + ++nextPreviewSource;
  const zoomSource = () => (props.sheet ? undefined : source);
  const duration = resource(
    () => (isVideo(props.item.mimeType) ? props.duration?.() : undefined),
    (read) => read,
  );
  const detail = () =>
    [
      duration.state() === 'ready' && duration() ? durationLabel(duration()!) : '',
      sizeLabel(props.item.bytes),
    ]
      .filter(Boolean)
      .join(' · ');
  const labels = () => (
    <>
      <Text
        style={{
          ...type.footnote,
          color: token(props.onPress ? 'glass-accent' : 'glass-foreground'),
          flexShrink: 1,
          numberOfLines: 1,
          textOverflow: 'ellipsis',
        }}
      >
        {props.item.name}
      </Text>
      <Text style={{ ...type.caption, color: token('glass-muted') }}>{detail()}</Text>
    </>
  );
  const content = () => (
    <>
      <If
        when={isVideo(props.item.mimeType)}
        else={<AttachmentGlyph mimeType={props.item.mimeType} />}
      >
        <View
          style={{
            width: 36,
            height: 36,
            borderRadius: 18,
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: token('glass-primary-pressed-bg'),
          }}
        >
          <Icon name="play" size={16} color={token('glass-primary-fg')} />
        </View>
      </If>
      <If when={props.stacked} else={labels()}>
        <View style={{ flexShrink: 1 }}>{labels()}</View>
      </If>
    </>
  );
  return (
    <If
      when={props.onPress}
      else={
        <View
          testID="chat-history-attachment"
          role="text"
          accessibilityLabel={tr('{name}, {size}', { name: props.item.name, size: detail() })}
          style={{ ...chipStyle, backgroundColor: token('inline-card') }}
        >
          {content()}
        </View>
      }
    >
      <View
        sharedElement={zoomSource()}
        style={{
          maxWidth: chipStyle.maxWidth,
          borderRadius: chipStyle.borderRadius,
        }}
      >
        <AttachmentMenu
          name={props.item.name}
          detail={detail()}
          image={isPreviewableImage(props.item.mimeType) ? props.cachedUrl?.() : undefined}
          file={file()}
          open={() => props.onPress?.(zoomSource())}
        >
          <Button
            testID="chat-history-attachment"
            accessibilityLabel={tr('Preview {name}', { name: props.item.name })}
            accessibilityHint={detail()}
            onPress={() => props.onPress?.(zoomSource())}
            activeStyle={{ backgroundColor: token('glass-action-pressed-bg') }}
            style={{
              ...chipStyle,
              minHeight: 44,
              minWidth: 44,
              backgroundColor: token('glass-action-bg'),
            }}
          >
            {content()}
            <Icon name="chevronRight" size={13} color={token('glass-accent')} />
          </Button>
        </AttachmentMenu>
      </View>
    </If>
  );
}
