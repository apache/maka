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
  computed,
  createAnimatedValue,
  effect,
  Image,
  inputAction,
  List,
  platform,
  reduceMotion,
  Scroll,
  signal,
  type Signal,
  Text,
  Video,
  View,
  token,
} from 'nsh';
import { iosAttachments } from 'maka/host';
import { Dialog } from 'nsh/base';
import { hasLiquidGlass } from 'nsh/mobile';
import { tr } from '../../locale';
import type { AttachmentPreview } from '../../state/attachmentPreview';
import { isPreviewableImage, isVideo } from '../../state/attachments';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, Button, glassSurfaceStyle, Icon } from '../../ui';
import { sizeLabel } from './AttachmentStrip';
import { ChatSheet } from './ChatSheet';
import { PreviewImage } from './PreviewImage';

function previewGlass(interactive = false) {
  if (hasLiquidGlass) return glassSurfaceStyle(22, { interactive });
  return {
    ...glassSurfaceStyle(22, { interactive }),
    backgroundColor: token('image-viewer-glass'),
    borderColor: token('image-viewer-border'),
  };
}

type PreviewProps = {
  preview: AttachmentPreview;
  onRemove?: () => void;
  draftAction?: { issue?: string; add(): void };
};

function zoomSource(preview: AttachmentPreview) {
  const state = preview.state();
  return state?.kind === 'ready' && !reduceMotion() && Number.parseInt(platform.version, 10) >= 18
    ? state.request.zoomSource
    : undefined;
}

export function AttachmentPreviewModal(props: PreviewProps) {
  const actions = createPreviewActions(props.preview);
  return (
    <>
      <If when={actions.route() === 'download'}>
        <ChatSheet
          title={tr('Attachment preview')}
          scrollId="document-download"
          onClose={props.preview.close}
        >
          <View style={{ alignItems: 'center', gap: 8 }}>
            <If
              when={props.preview.state()?.kind === 'failed'}
              else={
                <View role="progressbar" accessibilityLabel={tr('Loading…')}>
                  <Text style={{ ...type.body, color: token('foreground') }}>{tr('Loading…')}</Text>
                </View>
              }
            >
              <Text style={{ ...type.body, color: token('foreground') }}>
                {tr('Could not load attachment')}
              </Text>
              <ActionButton title={tr('Retry')} onPress={props.preview.retry} />
            </If>
          </View>
        </ChatSheet>
      </If>
      <If when={actions.route() === 'viewer'}>
        <PreviewDialog {...props} actions={actions} />
      </If>
    </>
  );
}

type ViewerProps = PreviewProps & { actions: ReturnType<typeof createPreviewActions> };

function PreviewDialog(props: ViewerProps) {
  const zoomed = signal(false);
  const nativeZoom = signal<boolean | undefined>(undefined);
  // `onOpen` is empty on other platforms; iOS reports what it installed.
  const opened = (event?: { iosZoomTransition?: boolean }) =>
    nativeZoom.set(event?.iosZoomTransition === true);
  return (
    <Dialog
      presentation="fullScreen"
      ios={{ zoomTransition: zoomSource(props.preview) }}
      closeOnSwipe={!zoomed()}
      animation={reduceMotion() ? 'none' : 'fade'}
      accessibilityLabel={tr('Attachment preview')}
      statusBar={{ foreground: 'light' }}
      onOpen={opened}
      onOpenChange={({ open }) => {
        if (!open) props.preview.close();
      }}
      style={{ flex: 1, backgroundColor: token('image-viewer-bg') }}
    >
      <PreviewBody {...props} zoomed={zoomed} nativeZoom={nativeZoom} />
    </Dialog>
  );
}

export function createPreviewActions(preview: AttachmentPreview) {
  const route = signal<'download' | 'viewer' | 'native' | null>(null);
  const document = signal<ReturnType<typeof iosAttachments.documentPreview>>(null);
  const action = signal<'preview' | 'share' | 'previewFailed' | 'shareFailed' | null>(null);
  const sharing = () => action() === 'share' || action() === 'preview';
  const present = async (
    handle: NonNullable<ReturnType<typeof iosAttachments.documentPreview>>,
    source: string,
  ) => {
    action.set('preview');
    try {
      await handle.present(source);
    } catch (cause) {
      if (document() !== handle) return;
      console.warn('Could not preview document', cause);
      action.set('previewFailed');
      route.set('viewer');
      return;
    }
    if (document() === handle) preview.close();
  };
  const quickLook = (source: string) => {
    const handle = document();
    const state = preview.state();
    if (handle && state?.kind === 'ready' && source === state.url && !sharing())
      void present(handle, source);
  };
  effect(() => {
    const state = preview.state();
    if (!state) return;
    action.update((current) => (current === 'share' ? current : null));
    const info = state.request.info;
    const handle =
      info && !isPreviewableImage(info.mimeType) && !isVideo(info.mimeType)
        ? iosAttachments.documentPreview(info.mimeType, info.name)
        : null;
    if (!handle) {
      route.set('viewer');
      return;
    }
    document.set(handle);
    cleanup(() => {
      document.set(null);
      handle.dispose();
    });
    if (state.kind !== 'ready') {
      route.set('download');
      return;
    }
    route.set('native');
    void present(handle, state.url);
  });
  return { route, document, action, sharing, quickLook };
}

function PreviewBody(
  props: ViewerProps & { zoomed: Signal<boolean>; nativeZoom: Signal<boolean | undefined> },
) {
  const info = () => props.preview.state()?.request.info;
  const replyImage = () => {
    const location = props.preview.state()?.request.location;
    return location?.kind === 'remote' && location.source.kind === 'artifact';
  };
  const shareLabel = () => (replyImage() ? tr('Save to Photos or share…') : tr('Share or save'));
  const gallery = () => props.preview.state()?.request.gallery;
  const zoomed = props.zoomed;
  const image = () => isPreviewableImage(info()?.mimeType ?? '');
  const video = () => isVideo(info()?.mimeType ?? '');
  const drag = createAnimatedValue(0);
  const titlePanEnabled = () => props.nativeZoom() === false || reduceMotion();
  const url = () => {
    const state = props.preview.state();
    return state?.kind === 'ready' ? state.url : null;
  };
  const { document, action, sharing, quickLook } = props.actions;
  const shareFailed = () => action() === 'shareFailed';
  const addToDraft = (source: string | null) => {
    if (source && source === url() && !sharing()) props.draftAction?.add();
  };
  const share = async (source: string | null) => {
    const state = props.preview.state();
    if (state?.kind !== 'ready' || state.url !== source || sharing()) return;
    action.set('share');
    try {
      await iosAttachments.share(source, state.request.info.name);
      action.set(null);
    } catch (cause) {
      console.warn('Could not share attachment', cause);
      action.set(props.preview.state() === state ? 'shareFailed' : null);
    }
  };
  const size = signal({ width: 0, height: 0 });
  const pageWidth = computed(() => size().width);
  effect(() => {
    pageWidth();
    url();
    zoomed.set(false);
  });
  const content = () => (
    <If
      when={size().width > 0 && size().height > 0 ? url() : null}
      else={
        <View
          style={{
            flex: 1,
            alignItems: 'center',
            justifyContent: 'center',
            gap: 8,
            padding: 16,
          }}
        >
          <If
            when={props.preview.state()?.kind === 'failed'}
            else={
              <View role="progressbar" accessibilityLabel={tr('Loading…')}>
                <Text style={{ ...type.footnote, color: token('image-viewer-muted') }}>
                  {tr('Loading…')}
                </Text>
              </View>
            }
          >
            <Text
              style={{
                ...type.body,
                color: token('image-viewer-foreground'),
                textAlign: 'center',
              }}
            >
              {tr('Could not load attachment')}
            </Text>
            <Button
              accessibilityLabel={tr('Retry')}
              onPress={props.preview.retry}
              activeStyle={
                hasLiquidGlass ? undefined : { backgroundColor: token('image-viewer-pressed') }
              }
              style={{
                ...previewGlass(true),
                minHeight: spacing.rowMinHeight,
                justifyContent: 'center',
                paddingHorizontal: 16,
              }}
            >
              <Text style={{ ...type.subheadlineMedium, color: token('image-viewer-foreground') }}>
                {tr('Retry')}
              </Text>
            </Button>
          </If>
        </View>
      }
    >
      {(source) => (
        <Each of={[source()]} key={(url) => url}>
          {(file) => (
            <If
              when={image()}
              else={
                <If
                  when={video()}
                  else={
                    <View
                      style={{
                        flex: 1,
                        alignItems: 'center',
                        justifyContent: 'center',
                        gap: 12,
                        paddingHorizontal: 24,
                      }}
                    >
                      <Icon name="file" size={48} color={token('image-viewer-muted')} />
                      <Text
                        style={{
                          ...type.body,
                          color: token('image-viewer-foreground'),
                          textAlign: 'center',
                          numberOfLines: 3,
                        }}
                      >
                        {info()?.name}
                      </Text>
                      <If when={document()}>
                        <Button
                          testID="chat-document-quick-look"
                          disabled={sharing()}
                          accessibilityLabel={
                            action() === 'preview' ? tr('Loading…') : tr('Quick Look')
                          }
                          onPress={inputAction(quickLook, file())}
                          activeStyle={
                            hasLiquidGlass
                              ? undefined
                              : { backgroundColor: token('image-viewer-pressed') }
                          }
                          style={{
                            ...previewGlass(true),
                            minHeight: spacing.rowMinHeight,
                            maxWidth: '100%',
                            justifyContent: 'center',
                            paddingHorizontal: 20,
                            paddingVertical: 8,
                          }}
                        >
                          <Text
                            style={{
                              ...type.subheadlineMedium,
                              color: token('image-viewer-foreground'),
                              flexShrink: 1,
                              textAlign: 'center',
                            }}
                          >
                            {action() === 'preview' ? tr('Loading…') : tr('Quick Look')}
                          </Text>
                        </Button>
                      </If>
                      <If when={action() === 'previewFailed'}>
                        <Text
                          style={{
                            ...type.footnote,
                            color: token('image-viewer-destructive'),
                            textAlign: 'center',
                          }}
                        >
                          {tr('Could not preview document')}
                        </Text>
                      </If>
                    </View>
                  }
                >
                  <Movie url={file()} mime={info()!.mimeType} name={info()!.name} />
                </If>
              }
            >
              <Scroll
                testID="chat-image-preview-zoom"
                minimumZoomScale={1}
                maximumZoomScale={4}
                onScroll={({ zoomScale }) => zoomed.set(zoomScale > 1.01)}
                centerContent
                bounces={false}
                scrollbar={false}
                style={{ flex: 1 }}
              >
                <PreviewImage
                  testID="chat-image-preview"
                  sharedElement={zoomSource(props.preview)}
                  src={file()}
                  accessibilityLabel={info()?.name}
                  style={{ width: size().width, height: size().height, objectFit: 'contain' }}
                  onError={({ message }) => props.preview.displayFailed(file(), message)}
                />
              </Scroll>
            </If>
          )}
        </Each>
      )}
    </If>
  );
  return (
    <View
      testID="chat-image-preview-body"
      style={{
        flex: 1,
        translate: [0, drag],
        paddingTop: 'calc(env(safe-area-inset-top) + 8px)',
        paddingBottom: 'env(safe-area-inset-bottom)',
        paddingLeft: 'env(safe-area-inset-left)',
        paddingRight: 'env(safe-area-inset-right)',
        gap: 8,
      }}
    >
      <View style={{ flexDirection: 'row', alignItems: 'center', paddingHorizontal: 12, gap: 8 }}>
        <View
          pan={titlePanEnabled() ? { y: drag } : undefined}
          panActivation={{ direction: 'down' }}
          onPanEnd={
            titlePanEnabled()
              ? (event) => {
                  if (!event.cancelled && (event.value?.y ?? 0) + event.velocity.y * 0.15 > 100)
                    props.preview.close();
                  else if (reduceMotion()) drag.set(0);
                  else drag.spring(0, { velocity: event.velocity.y });
                }
              : undefined
          }
          style={{
            ...previewGlass(),
            flex: 1,
            minWidth: 0,
            minHeight: spacing.rowMinHeight,
            justifyContent: 'center',
            paddingHorizontal: 14,
            paddingVertical: 4,
          }}
        >
          <Text
            style={{
              ...type.subheadlineMedium,
              color: token('image-viewer-foreground'),
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {replyImage() ? tr('Original image') : info()?.name}
          </Text>
          <If when={info()}>
            {(file) => (
              <Text style={{ ...type.caption, color: token('image-viewer-muted') }}>
                {gallery() ? gallery()!.index + 1 + ' / ' + gallery()!.items.length + ' · ' : ''}
                {sizeLabel(file().bytes)}
              </Text>
            )}
          </If>
        </View>
        <If when={props.onRemove}>
          <PreviewButton
            name="trash"
            label={tr('Remove {name}', { name: info()?.name ?? '' })}
            onPress={() => props.onRemove?.()}
          />
        </If>
        <PreviewButton name="close" label={tr('Close')} onPress={props.preview.close} />
      </View>
      <View style={{ flex: 1 }} onLayout={({ bounds }) => size.set(bounds.size)}>
        <If when={gallery() && pageWidth() > 0} else={content()}>
          <Each of={[pageWidth()]} key={(width) => width}>
            {(width) => (
              <List
                testID="chat-image-pager"
                each={gallery()!.items}
                horizontal
                pagingEnabled
                scrollable={!zoomed()}
                scrollbar={false}
                estimatedItemSize={width()}
                initialScrollIndex={gallery()!.index}
                style={{ flex: 1 }}
                onScrollEnd={({ offset }) => {
                  if (!zoomed()) props.preview.goTo(Math.round(offset.x / width()));
                }}
              >
                {(_, index) => (
                  <View style={{ width: width(), height: size().height }}>
                    <If
                      when={gallery()?.index === index()}
                      else={
                        <If when={props.preview.cachedImage(index())}>
                          {(src) => (
                            <Image
                              src={src()}
                              style={{
                                width: width(),
                                height: size().height,
                                objectFit: 'contain',
                              }}
                            />
                          )}
                        </If>
                      }
                    >
                      {content()}
                    </If>
                  </View>
                )}
              </List>
            )}
          </Each>
        </If>
      </View>
      <If when={url() || gallery()}>
        <View style={{ alignItems: 'center', gap: 8, paddingHorizontal: 12, paddingBottom: 8 }}>
          <If when={shareFailed()}>
            <Text style={{ ...type.footnote, color: token('image-viewer-destructive') }}>
              {tr('Could not share attachment')}
            </Text>
          </If>
          <If when={props.draftAction}>
            {(draft) => (
              <PreviewAction
                icon="plus"
                label={draft().issue ?? tr('Add to draft for editing')}
                disabled={sharing() || !!draft().issue}
                onPress={inputAction(addToDraft, url())}
              />
            )}
          </If>
          <PreviewAction
            icon="share"
            label={shareLabel()}
            disabled={sharing() || !url()}
            onPress={inputAction(share, url())}
          />
        </View>
      </If>
    </View>
  );
}

function PreviewAction(props: {
  label: string;
  icon: 'plus' | 'share';
  disabled: boolean;
  onPress: () => void;
}) {
  return (
    <Button
      disabled={props.disabled}
      accessibilityLabel={props.label}
      onPress={props.onPress}
      activeStyle={hasLiquidGlass ? undefined : { backgroundColor: token('image-viewer-pressed') }}
      style={{
        ...previewGlass(true),
        minHeight: spacing.rowMinHeight,
        maxWidth: '100%',
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
        paddingHorizontal: 20,
      }}
    >
      <Icon name={props.icon} size={20} color={token('image-viewer-foreground')} />
      <Text
        style={{
          ...type.subheadlineMedium,
          color: token('image-viewer-foreground'),
          flexShrink: 1,
          textAlign: 'center',
        }}
      >
        {props.label}
      </Text>
    </Button>
  );
}

function Movie(props: { url: string; mime: string; name: string }) {
  const path = signal<string | null>(null);
  const failed = signal(false);
  effect(() => {
    let active = true;
    let file: Awaited<ReturnType<typeof iosAttachments.playback>> | undefined;
    cleanup(() => {
      active = false;
      file?.dispose();
    });
    void iosAttachments.playback(props.url, props.mime).then(
      (staged) => {
        if (!active) return staged.dispose();
        file = staged;
        path.set(staged.path);
      },
      (cause) => {
        if (!active) return;
        console.warn('Could not stage video', cause);
        failed.set(true);
      },
    );
  });
  return (
    <If
      when={failed() ? null : path()}
      else={
        <View style={{ flex: 1, alignItems: 'center', justifyContent: 'center' }}>
          <Text style={{ ...type.body, color: token('image-viewer-foreground') }}>
            {failed() ? tr('Could not play video') : tr('Loading…')}
          </Text>
        </View>
      }
    >
      {(src) => (
        <Video
          src={src()}
          controls
          audioSession="playback"
          accessibilityLabel={props.name}
          style={{ flex: 1, objectFit: 'contain' }}
          onError={() => failed.set(true)}
        />
      )}
    </If>
  );
}

function PreviewButton(props: { name: 'close' | 'trash'; label: string; onPress: () => void }) {
  return (
    <Button
      accessibilityLabel={props.label}
      onPress={props.onPress}
      activeStyle={hasLiquidGlass ? undefined : { backgroundColor: token('image-viewer-pressed') }}
      style={{
        ...previewGlass(true),
        width: spacing.rowMinHeight,
        height: spacing.rowMinHeight,
        alignItems: 'center',
        justifyContent: 'center',
      }}
    >
      <Icon
        name={props.name}
        size={19}
        color={token(
          props.name === 'trash' ? 'image-viewer-destructive' : 'image-viewer-foreground',
        )}
      />
    </Button>
  );
}
