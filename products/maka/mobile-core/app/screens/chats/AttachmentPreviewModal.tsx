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
  type ScrollRef,
  signal,
  type Signal,
  Text,
  Video,
  View,
  token,
} from 'nsh';
import { iosAttachments } from 'maka/host';
import { Dialog, Toolbar } from 'nsh/base';
import { tr } from '../../locale';
import type { AttachmentPreview } from '../../state/attachmentPreview';
import { isPreviewableImage, isVideo, memoryIssue } from '../../state/attachments';
import { documentCandidate, documentResult, documentRoute } from '../../state/documentPreview';
import { spacing, type } from '../../theme/tokens';
import { PreviewSession } from '../../state/previewSession';
import {
  ActionButton,
  Button,
  glassContentPressStyle,
  glassSurfaceStyle,
  Icon,
  useLiquidGlass,
} from '../../ui';
import { sizeLabel } from './AttachmentStrip';
import { ChatSheet } from './ChatSheet';
import { PreviewImage } from './PreviewImage';

function previewGlass(interactive = false) {
  if (useLiquidGlass()) return glassSurfaceStyle(22, { interactive });
  return {
    ...glassSurfaceStyle(22, { interactive }),
    backgroundColor: token('image-viewer-glass'),
    borderColor: token('image-viewer-border'),
  };
}

type PreviewProps = {
  preview: AttachmentPreview;
  onShareFile: (path: string, version: string) => void;
  exporting?: boolean;
  onRemove?: () => void;
  markup?: (file: File) => boolean | { issue: string };
  draftAction?: { issue?: string; add(): void };
};

function zoomSource(preview: AttachmentPreview) {
  return !reduceMotion() && Number.parseInt(platform.version, 10) >= 18
    ? preview.state()?.request.zoomSource
    : undefined;
}

export function AttachmentPreviewModal(props: PreviewProps) {
  const actions = createPreviewActions(props);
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

type ViewerProps = PreviewProps & {
  actions: ReturnType<typeof createPreviewActions>;
};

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

function createPreviewActions(props: PreviewProps) {
  const preview = props.preview;
  const url = () => {
    const state = preview.state();
    return state?.kind === 'ready' ? state.url : null;
  };
  type Session = PreviewSession<NonNullable<ReturnType<typeof iosAttachments.documentPreview>>>;
  let activeGallery: ReturnType<AttachmentPreview['documentGallery']>;
  const route = signal<'download' | 'viewer' | 'native' | null>(null);
  const document = signal<Session | null>(null);
  const action = signal<
    'preview' | 'share' | 'previewFailed' | 'shareFailed' | { issue: string } | null
  >(null);
  const sharing = () => action() === 'share' || action() === 'preview';
  const present = async (session: Session, source: string) => {
    action.set('preview');
    const image = isPreviewableImage(preview.state()?.request.info?.mimeType ?? '');
    let failure: { cause: unknown } | undefined;
    let gallery: ReturnType<AttachmentPreview['documentGallery']>;
    try {
      const state = preview.state();
      gallery =
        !image && state?.kind === 'ready' && state.request.messageItems
          ? preview.documentGallery(
              (mime) => iosAttachments.supportsDocument(mime),
              (index, url, mime, name) => session.handle.supply(index, url, mime, name),
            )
          : undefined;
      activeGallery = gallery;
      const result = await session.present(
        source,
        url,
        gallery
          ? session.handle
              .presentGallery(source, gallery.index, gallery.count, gallery.request, tr('Loading…'))
              .then(() => null)
          : session.handle.present(source),
        props.markup,
      );
      if (result === undefined || document() !== session) return;
      if (image) {
        action.set(result);
        return;
      }
    } catch (cause) {
      failure = { cause };
    } finally {
      if (activeGallery === gallery) {
        gallery?.dispose();
        activeGallery = undefined;
      }
    }
    const next = documentResult(
      document(),
      session,
      failure ? 'failed' : 'dismissed',
      preview.state()?.request.draftKey,
    );
    if (!next) return;
    if (next.route === 'close') return preview.close();
    if (failure) console.warn('Could not preview document', failure.cause);
    action.set(
      image && (failure?.cause as { code?: string })?.code === 'memory'
        ? { issue: memoryIssue() }
        : next.action,
    );
    route.set(next.route);
  };
  const quickLook = (source: string) => {
    const session = document();
    const state = preview.state();
    if (session && state?.kind === 'ready' && source === state.url && !sharing())
      void present(session, source);
  };
  effect(() => {
    const state = preview.state();
    if (!state) return;
    action.update((current) => (current === 'share' ? current : null));
    if (state.kind === 'file') {
      route.set('viewer');
      return;
    }
    const info = documentCandidate(state.request.info);
    const candidate =
      info ??
      (state.kind === 'ready' && isPreviewableImage(state.request.info.mimeType)
        ? state.request.info
        : null);
    const native = candidate
      ? iosAttachments.documentPreview(candidate.mimeType, candidate.name)
      : null;
    const session = native ? new PreviewSession(native) : null;
    const next = documentRoute(state, !!info && !!session, state.request.draftKey);
    if (session) {
      document.set(session);
      cleanup(() => {
        document.set(null);
        activeGallery?.dispose();
        activeGallery = undefined;
        session.dispose();
      });
      route.set(next.kind);
      if (next.kind === 'native') void present(session, next.url);
    } else route.set(next.kind);
  });
  return { route, document, action, sharing, quickLook };
}

function PreviewBody(
  props: ViewerProps & {
    zoomed: Signal<boolean>;
    nativeZoom: Signal<boolean | undefined>;
  },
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
  const imageToolbar = () => platform.os === 'ios' && (image() || !!gallery());
  const video = () => isVideo(info()?.mimeType ?? '');
  const drag = createAnimatedValue(0);
  const dismissPanEnabled = () => !zoomed() && (props.nativeZoom() === false || reduceMotion());
  effect(() => {
    if (!dismissPanEnabled()) drag.set(0);
  });
  const url = () => {
    const state = props.preview.state();
    return state?.kind === 'ready' ? state.url : null;
  };
  const { document, action, sharing, quickLook } = props.actions;
  const markupIssue = () => {
    const state = action();
    if (state === 'previewFailed') return tr('Could not add marked-up copy');
    if (state && typeof state === 'object') return state.issue;
  };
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
  const focused = signal(false);
  const toggleControls = () => focused.set(!focused());
  const toolbarVisibility = () => (focused() ? 'hidden' : 'visible');
  let zoomView: ScrollRef | undefined;
  let pendingTap: ReturnType<typeof setTimeout> | undefined;
  const cancelTap = () => clearTimeout(pendingTap);
  // Raw touch capture on Android lets the dismiss gate intercept a pinch before Scroll sees it.
  // Its press-down inside Scroll waits one tap timeout before firing.
  const android = platform.os === 'android';
  const pageWidth = computed(() => size().width);
  effect(() => {
    if (gallery()) pageWidth();
    url();
    zoomed.set(false);
    focused.set(false);
    cleanup(cancelTap);
  });
  const fileDetails = () => {
    const state = props.preview.state();
    return state?.kind === 'file' ? state : null;
  };
  const buttons = (compact: boolean) => (
    <>
      <If when={image() && document() && props.markup}>
        <PreviewAction
          compact={compact}
          icon="compose"
          label={tr('Mark up a copy')}
          disabled={sharing()}
          onPress={inputAction(quickLook, url()!)}
        />
      </If>
      <If when={props.draftAction}>
        {(draft) => (
          <PreviewAction
            compact={compact}
            icon="plus"
            label={(!compact && draft().issue) || tr('Add to draft for editing')}
            disabled={sharing() || !!draft().issue}
            onPress={inputAction(addToDraft, url())}
          />
        )}
      </If>
      <PreviewAction
        compact={compact}
        icon="share"
        label={shareLabel()}
        disabled={sharing() || !url()}
        onPress={inputAction(share, url())}
      />
    </>
  );
  const content = () => (
    <If when={fileDetails()} else={media()}>
      {(file) => (
        <View
          style={{
            flex: 1,
            justifyContent: 'center',
            alignItems: 'center',
            paddingHorizontal: 24,
            gap: 16,
          }}
        >
          <Icon name="file" size={48} color={token('image-viewer-muted')} />
          <Text
            style={{
              ...type.body,
              textAlign: 'center',
              color: token('image-viewer-foreground'),
            }}
          >
            {file().path}
          </Text>
          <PreviewAction
            icon="share"
            label={tr('Download and share…')}
            disabled={!!props.exporting}
            onPress={() => {
              if (props.exporting) return;
              const { path, version } = file();
              props.preview.close();
              props.onShareFile(path, version);
            }}
          />
        </View>
      )}
    </If>
  );
  const media = () => (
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
                useLiquidGlass() ? undefined : { backgroundColor: token('image-viewer-pressed') }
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
                            useLiquidGlass()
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
                  <Movie url={file()} name={info()!.name} />
                </If>
              }
            >
              <Scroll
                testID="chat-image-preview-zoom"
                ref={(view) => (zoomView = view)}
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
                  onPressDown={android ? cancelTap : undefined}
                  onPress={({ clickCount, position }) => {
                    cancelTap();
                    if (clickCount === 0) toggleControls();
                    else if (clickCount === 1)
                      pendingTap = setTimeout(toggleControls, android ? 400 : 300);
                    else if (clickCount === 2) {
                      const animated = !reduceMotion();
                      zoomView?.zoomTo(
                        zoomed()
                          ? { scale: 1, animated }
                          : { scale: 2.5, x: position.x, y: position.y, animated },
                      );
                    }
                  }}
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
      onTouchStartCapture={android ? undefined : cancelTap}
      onPress={focused() ? () => focused.set(false) : undefined}
      pan={dismissPanEnabled() ? { y: drag } : undefined}
      panActivation={dismissPanEnabled() ? { direction: 'down', activeOffsetY: 24 } : undefined}
      onPanEnd={
        dismissPanEnabled()
          ? (event) => {
              if (!event.cancelled && (event.value?.y ?? 0) + event.velocity.y * 0.15 > 100)
                props.preview.close();
              else if (reduceMotion()) drag.set(0);
              else drag.spring(0, { velocity: event.velocity.y });
            }
          : undefined
      }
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
      <View
        style={{
          visibility: toolbarVisibility(),
          flexDirection: 'row',
          alignItems: 'center',
          paddingHorizontal: 12,
          gap: 8,
        }}
      >
        <View
          style={{
            ...(imageToolbar() ? {} : previewGlass()),
            flex: 1,
            minWidth: 0,
            minHeight: spacing.rowMinHeight,
            justifyContent: 'center',
            paddingHorizontal: imageToolbar() ? 4 : 14,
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
      <If when={url() || (gallery() && !fileDetails())}>
        <View
          style={{
            visibility: toolbarVisibility(),
            alignItems: 'center',
            gap: 8,
            paddingHorizontal: 12,
            paddingBottom: 8,
          }}
        >
          <If when={shareFailed()}>
            <Text style={{ ...type.footnote, color: token('image-viewer-destructive') }}>
              {tr('Could not share attachment')}
            </Text>
          </If>
          <If when={image() && markupIssue()}>
            <Text style={{ ...type.footnote, color: token('image-viewer-destructive') }}>
              {markupIssue()}
            </Text>
          </If>
          <If when={imageToolbar()} else={buttons(false)}>
            <If when={props.draftAction?.issue}>
              {(issue) => (
                <Text
                  style={{
                    ...type.footnote,
                    color: token('image-viewer-muted'),
                    textAlign: 'center',
                  }}
                >
                  {issue()}
                </Text>
              )}
            </If>
            <Toolbar style={{ ...previewGlass(), alignItems: 'center', gap: 8 }}>
              {buttons(true)}
            </Toolbar>
          </If>
        </View>
      </If>
    </View>
  );
}

function PreviewAction(props: {
  compact?: boolean;
  label: string;
  icon: 'plus' | 'share' | 'compose';
  disabled: boolean;
  onPress: () => void;
}) {
  if (props.compact) {
    return (
      <PreviewButton
        name={props.icon === 'plus' ? 'chatPlus' : props.icon === 'compose' ? 'markup' : 'share'}
        label={props.label}
        disabled={props.disabled}
        onPress={props.onPress}
      />
    );
  }
  return (
    <Button
      disabled={props.disabled}
      accessibilityLabel={props.label}
      onPress={props.onPress}
      activeStyle={
        useLiquidGlass() ? undefined : { backgroundColor: token('image-viewer-pressed') }
      }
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

function Movie(props: { url: string; name: string }) {
  const failed = signal(false);
  return (
    <If
      when={!failed()}
      else={
        <View style={{ flex: 1, alignItems: 'center', justifyContent: 'center' }}>
          <Text style={{ ...type.body, color: token('image-viewer-foreground') }}>
            {tr('Could not play video')}
          </Text>
        </View>
      }
    >
      <Video
        src={props.url}
        controls
        audioSession="playback"
        accessibilityLabel={props.name}
        style={{ flex: 1, objectFit: 'contain' }}
        onError={() => failed.set(true)}
      />
    </If>
  );
}

const previewSymbols = {
  close: 'xmark',
  trash: 'trash',
  chatPlus: 'plus.bubble',
  markup: 'pencil.tip',
  share: 'square.and.arrow.up',
};

function PreviewButton(props: {
  name: keyof typeof previewSymbols;
  label: string;
  disabled?: boolean;
  onPress: () => void;
}) {
  const standalone = props.name === 'close' || props.name === 'trash';
  return (
    <Button
      disabled={props.disabled}
      accessibilityLabel={props.label}
      onPress={props.onPress}
      ios={{ largeContentSymbol: previewSymbols[props.name] }}
      activeStyle={
        useLiquidGlass()
          ? standalone
            ? undefined
            : glassContentPressStyle()
          : { backgroundColor: token('image-viewer-pressed') }
      }
      style={{
        ...(standalone ? previewGlass(true) : { borderRadius: spacing.pillRadius }),
        width: spacing.rowMinHeight,
        height: spacing.rowMinHeight,
        alignItems: 'center',
        justifyContent: 'center',
      }}
    >
      <Icon
        name={props.name}
        size={standalone ? 19 : 20}
        color={token(
          props.name === 'trash' ? 'image-viewer-destructive' : 'image-viewer-foreground',
        )}
      />
    </Button>
  );
}
