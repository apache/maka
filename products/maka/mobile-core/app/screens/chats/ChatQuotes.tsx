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

import { UserText } from './UserMessageBody';
import { trimHostWhitespace } from '../../hostText';
import {
  computed,
  createAnimatedValue,
  effect,
  fontScale,
  platform,
  windowSize,
  reduceMotion,
  Image,
  List,
  Scroll,
  signal,
  Text,
  token,
  untracked,
  View,
  type JSX,
  type ViewRef,
} from 'nsh';
import {
  ContextMenu,
  MenuButton,
  type MenuButtonItem,
  TextView,
  type TextViewBlock,
  type TextViewCustomNode,
  type TextViewHeading,
  type TextViewProps,
  type TextViewRef,
  type TextViewImage,
  type TextViewImageContext,
} from 'nsh/base';
import { ChatMarkdown } from '../../CodeBlockModal';
import { SpecSession, splitSpecMarkdown } from '../../../../workbench/app/spec/session';
import { type createSpecSessions, SpecView, specExtensions } from '../../spec/SpecView';
import { historyBodyKey, type LivePreviewSnapshot } from '../../streaming';
import type { AgentHistoryChunk } from '../../bridge';
import type { ReplyArtifact } from '../../state/replyAttachment';
import {
  replyGallery,
  type AttachmentPreview,
  type ReplyImageSource,
} from '../../state/attachmentPreview';
import {
  collectReplyImages,
  normalizeReplyImageAlts,
  fitReplyImage,
  replyMarkdownInput,
  type GalleryTile,
} from './replyGallery';
import { standaloneCitation, type CitationLink, type InlineCitation } from './inlineCitations';
import { formatCount, tr } from '../../locale';
import {
  isCompleteHistoryRow,
  type DraftLink,
  type DraftQuote,
  type HistoryRow,
} from '../../state/chat';
import { chatLinkTarget, showToast } from '../../state/hostPool';
import { createTextCopy } from '../../copyText';
import { moreReplyMenuItems } from './replyActions';
import { motion, spacing, type } from '../../theme/tokens';
import {
  Button,
  GroupDivider,
  InsetGroup,
  glassContentPressStyle,
  glassSurfaceStyle,
  useLiquidGlass,
  ActionButton,
  Icon,
} from '../../ui';
import { AttachmentMenu } from './AttachmentStrip';
import { canLocateSentQuote, passageRange, type SentQuote } from './quoteSelection';
import { chatDrag } from './chatDrag';
import { replyImageKey, replyImageName } from '../../state/replyImages';
import { messageActions } from './messageActions';
import { isFinalBody, type ReplyShare } from './replyShare';

function isQuotable(row: HistoryRow) {
  return !row.first.sourceCitation && Boolean(trimHostWhitespace(row.text));
}

type ReplyImages = {
  imageActions?: (
    id: string,
    url: string,
  ) => { name: string; draft?: { issue?: string; add(): void } } | undefined;
  canPreview: () => boolean;
  inlineImage: AttachmentPreview['inlineImage'];
  onPreviewImage: (request: Parameters<AttachmentPreview['open']>[0]) => void;
};

let nextReplyImage = 0;

function ReplyImage(
  props: ReplyImages & {
    source: ReplyImageSource;
    name: string;
    context?: TextViewImageContext;
    visible?: boolean;
    initialWidth?: number;
    strip?: boolean;
  },
) {
  const address = props.strip
    ? computed(() => (props.visible === false ? undefined : props.source))
    : () => props.source;
  const loaded = props.inlineImage(address);
  const name = () => replyImageName(props.source, props.name, tr('Original image'));
  const previewLabel = () => tr('Preview {name}', { name: name() });
  const linked = () => props.context?.link != null;
  const interactive = () => !linked() && props.canPreview();
  const placeholder = () => {
    const source = props.source;
    return interactive() && source.kind === 'artifact' && source.sessionId
      ? previewLabel()
      : name();
  };
  const instance = ++nextReplyImage;
  const size = () => loaded()?.size;
  // Inline attachments are measured without a paragraph width constraint.
  const thumbnail = () =>
    props.context?.flow === 'inline'
      ? Math.max(props.context.lineHeight, spacing.rowMinHeight)
      : undefined;
  const block = platform.os === 'ios' && props.context?.flow !== 'inline';
  const available = signal(props.strip ? 104 : (props.initialWidth ?? windowSize().width));
  const failed = signal<string | undefined>(undefined);
  const imageUrl = () => (loaded()?.url !== failed() ? loaded()?.url : undefined);
  const frame = computed(() => {
    const image = size();
    if (block && imageUrl() && image) {
      const fitted = fitReplyImage(
        image,
        available(),
        props.strip ? 128 : windowSize().height * 0.45,
      );
      if (fitted) return { ...fitted, maxWidth: '100%' as const };
    }
    return {
      width: thumbnail() ?? (!block ? image?.width : undefined),
      height: thumbnail(),
      maxWidth: '100%' as const,
    };
  });
  const displayed = signal<string>();
  const imageDrag = chatDrag(() => {
    const url = displayed();
    if (url && url === loaded()?.url && interactive()) return { image: url };
  });
  const border = () =>
    block && !props.strip && imageUrl()
      ? {
          borderWidth: spacing.hairline,
          borderColor: token('border'),
          borderRadius: 12,
          overflow: 'hidden' as const,
        }
      : {};
  const zoomSource = () => (imageUrl() && interactive() ? 'reply-image-' + instance : undefined);
  const open = () =>
    props.onPreviewImage({
      zoomSource: zoomSource(),
      location: { kind: 'remote', source: props.source },
    });
  const file = () => {
    const url = imageUrl();
    if (!url) return;
    const source = props.source;
    if (source.kind === 'workspace') return { url, name: source.path.split('/').at(-1)! };
    const actions = props.imageActions?.(source.id, url);
    if (actions) return { url, ...actions };
  };
  const content = () => (
    <If
      when={imageUrl()}
      else={
        <If
          when={props.strip}
          else={
            <Text
              style={{
                ...type.body,
                color: token(linked() || interactive() ? 'primary' : 'muted-foreground'),
                numberOfLines: thumbnail() ? 1 : undefined,
              }}
            >
              {placeholder()}
            </Text>
          }
        >
          <If
            when={failed() && failed() === loaded()?.url}
            else={<Icon name="photo" size={22} color={token('muted-foreground')} />}
          >
            <Text
              style={{
                ...type.caption,
                color: token('muted-foreground'),
                textAlign: 'center',
                numberOfLines: 2,
                textOverflow: 'ellipsis',
                maxWidth: 96,
              }}
            >
              {name()}
            </Text>
          </If>
        </If>
      }
    >
      {(url) => (
        <Image
          sharedElement={zoomSource()}
          src={url()}
          accessibilityLabel={name()}
          onLoad={() => displayed.set(url())}
          onError={({ message }) => {
            displayed.set(undefined);
            console.warn('Could not display reply image', message);
            failed.set(url());
          }}
          style={{
            width: block ? frame().width : '100%',
            maxWidth: '100%',
            height: frame().height,
            aspectRatio:
              !block && !thumbnail() && size() ? size()!.width / size()!.height : undefined,
            borderRadius: block && !props.strip ? 12 : 0,
            ...border(),
            objectFit: 'contain',
            pointerEvents: 'none',
          }}
        />
      )}
    </If>
  );
  return (
    <View
      ref={imageDrag}
      onLayout={
        block
          ? ({ bounds }) => {
              if (bounds.size.width > 0) available.set(bounds.size.width);
            }
          : undefined
      }
      style={{
        width: props.strip ? 104 : block ? '100%' : undefined,
        height: props.strip ? 128 : undefined,
        maxWidth: '100%',
        alignItems: props.strip ? 'center' : 'flex-start',
        justifyContent: props.strip ? 'center' : undefined,
        backgroundColor: props.strip ? token('inline-card') : undefined,
        borderWidth: props.strip ? spacing.hairline : undefined,
        borderColor: props.strip ? token('border') : undefined,
        borderRadius: props.strip ? 12 : undefined,
        overflow: props.strip ? 'hidden' : undefined,
        pointerEvents: interactive() ? undefined : 'none',
      }}
    >
      <If
        when={!linked()}
        else={
          <View style={frame()}>
            {content()}
            <If
              when={
                block &&
                imageUrl() &&
                (frame().width ?? 0) >= spacing.rowMinHeight &&
                (frame().height ?? 0) >= spacing.rowMinHeight
              }
            >
              <View
                style={{
                  position: 'absolute',
                  bottom: 6,
                  right: 6,
                  backgroundColor: token('image-viewer-glass'),
                  width: 26,
                  height: 26,
                  borderRadius: 13,
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="link" color={token('image-viewer-foreground')} size={14} />
              </View>
            </If>
          </View>
        }
      >
        <AttachmentMenu
          disabled={!interactive()}
          name={name()}
          image={file()?.url}
          file={file()}
          open={open}
        >
          <Button
            disabled={!interactive()}
            disabledStyle={{ opacity: 1 }}
            accessibilityLabel={interactive() ? previewLabel() : name()}
            style={{
              ...frame(),
              width: props.strip ? '100%' : frame().width,
              height: props.strip ? '100%' : frame().height,
              minHeight: spacing.rowMinHeight,
              minWidth: block ? Math.min(available(), spacing.rowMinHeight) : undefined,
              alignItems: props.strip ? 'center' : 'flex-start',
              justifyContent: props.strip ? 'center' : undefined,
            }}
            onPress={open}
          >
            {content()}
          </Button>
        </AttachmentMenu>
      </If>
    </View>
  );
}

function renderReplyImage(
  image: TextViewImage,
  context: TextViewImageContext,
  resolve: () => ReplyImageSource | undefined,
  props: ReplyImages,
) {
  const source = computed(resolve, {
    equals: (a, b) =>
      a === b ||
      (a?.kind === 'workspace' && b?.kind === 'workspace'
        ? a.path === b.path
        : a?.kind === 'artifact' &&
          b?.kind === 'artifact' &&
          a.id === b.id &&
          a.sessionId === b.sessionId),
  });
  if (!source()) {
    return (
      <TextView
        style={{ pointerEvents: 'none' }}
        document={{ blocks: [{ type: 'paragraph', content: [{ type: 'image', ...image }] }] }}
      />
    );
  }
  return (
    <ReplyImage
      source={source()!}
      name={image.alt?.trim() || tr('Original image')}
      context={context}
      imageActions={props.imageActions}
      canPreview={props.canPreview}
      inlineImage={props.inlineImage}
      onPreviewImage={props.onPreviewImage}
    />
  );
}

type ReplyMedia = ReplyImages & { artifact: (url: string) => ReplyArtifact | undefined };

function GalleryThumbnail(props: {
  tile: GalleryTile;
  visible: boolean;
  media: ReplyMedia;
  open: () => void;
  onShareFile?: (path: string) => void;
}) {
  const address = computed(() => (props.visible ? props.tile.source : undefined));
  const loaded = props.media.inlineImage(address);
  const label = () => replyImageName(props.tile.source, props.tile.label, tr('Original image'));
  const file = () => {
    const url = loaded()?.url;
    const source = props.tile.source;
    if (source.kind === 'workspace') {
      if (url) return { url, name: source.path.split('/').at(-1)! };
      if (props.onShareFile) return { path: source.path, share: props.onShareFile };
      return;
    }
    if (!url) return;
    const actions = props.media.imageActions?.(source.id, url);
    if (actions) return { url, ...actions };
  };
  return (
    <AttachmentMenu
      disabled={!props.media.canPreview()}
      name={label()}
      image={loaded()?.url}
      file={file()}
      open={props.open}
    >
      <Button
        disabled={!props.media.canPreview()}
        disabledStyle={{ opacity: 1 }}
        accessibilityLabel={
          props.media.canPreview() ? tr('Preview {name}', { name: label() }) : label()
        }
        onPress={props.open}
        style={{ width: 104, gap: 5 }}
      >
        <View
          style={{
            width: 104,
            height: 128,
            overflow: 'hidden',
            borderRadius: 10,
            backgroundColor: token('inline-card'),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <If
            when={loaded()?.url}
            else={<Icon name="photo" size={22} color={token('muted-foreground')} />}
          >
            {(url) => (
              <Image
                src={url()}
                style={{ width: 104, height: 128, objectFit: 'cover', pointerEvents: 'none' }}
              />
            )}
          </If>
        </View>
        <Text
          style={{
            ...type.caption,
            color: token('muted-foreground'),
            numberOfLines: 1,
            textOverflow: 'ellipsis',
          }}
        >
          {label()}
        </Text>
      </Button>
    </AttachmentMenu>
  );
}

// Use the opening fence's absolute UTF-8 position, not a page-relative slot.
// Advance incrementally: encoding each prefix would be quadratic on long replies.
function replySegments(key: string, text: string, offset: number) {
  let previous = 0;
  return splitSpecMarkdown(text).map((segment) => {
    offset += Buffer.byteLength(text.slice(previous, segment.start));
    previous = segment.start;
    return { ...segment, key: key + '/' + segment.kind + ':' + offset };
  });
}

function collectSpecNodes(blocks: TextViewBlock[], nodes: TextViewCustomNode[]) {
  for (const block of blocks) {
    if (block.type === 'custom' && block.name === 'spec') nodes.push(block);
    else if (block.type === 'list')
      for (const item of block.items) collectSpecNodes(item.children, nodes);
    else if ('children' in block && block.children) collectSpecNodes(block.children, nodes);
  }
}

function CitationLabel(props: { citation: CitationLink }) {
  return (
    <Text
      style={{
        ...type.caption,
        color: token('muted-foreground'),
        maxWidth: 180,
        numberOfLines: 1,
        textOverflow: 'ellipsis',
      }}
    >
      {props.citation.site}
    </Text>
  );
}

function CitationChip(props: {
  citation: CitationLink;
  onLink: (url: string) => void;
  standalone?: boolean;
}) {
  const pill = () => ({
    backgroundColor: token('surface-muted'),
    borderRadius: spacing.pillRadius,
    paddingHorizontal: 7,
    paddingVertical: 2,
  });
  if (props.standalone) {
    return (
      <Button
        role="link"
        accessibilityLabel={`${props.citation.title} · ${props.citation.site}`}
        onPress={() => props.onLink(props.citation.url)}
        class="active:opacity-60"
        style={{ minWidth: 44, minHeight: 44, alignItems: 'center', justifyContent: 'center' }}
      >
        <View style={pill()}>
          <CitationLabel citation={props.citation} />
        </View>
      </Button>
    );
  }
  return (
    <Button
      role="link"
      accessibilityLabel={`${props.citation.title} · ${props.citation.site}`}
      onPress={() => props.onLink(props.citation.url)}
      hitSlop={{ top: 2, bottom: 2 }}
      class="active:opacity-60"
      style={{ ...pill(), verticalAlign: 'middle', alignSelf: 'flex-start', marginHorizontal: 2 }}
    >
      <CitationLabel citation={props.citation} />
    </Button>
  );
}

export function replyExtensions(extensions: TextViewProps['extensions']) {
  if (!specExtensions) return extensions;
  return extensions?.length ? [...specExtensions, ...extensions] : specExtensions;
}

export type PassageFocus =
  | { kind: 'draft'; id: number }
  | { kind: 'history'; sourceKey: string; text: string };

export type Passage = {
  id: string;
  title: string;
  text: string;
  active: boolean;
  reveal?: PassageFocus;
  press?: () => void;
};

function passageStyles() {
  return {
    mark: {
      backgroundColor: token('primary-tint'),
      borderRadius: 3,
      textDecorationStyle: 'dashed' as const,
      textDecorationColor: token('glass-accent'),
      textDecorationThickness: 1.5,
    },
    activeMark: {
      color: token('foreground'),
      backgroundColor: token('glass-action-pressed-bg'),
      borderRadius: 3,
      textDecorationStyle: 'solid' as const,
      textDecorationColor: token('glass-accent'),
      textDecorationThickness: 2,
    },
  };
}

export function ReplyMarkdown(
  props: Omit<TextViewProps, 'ref' | 'marks' | 'onMarkPress'> & {
    body: string;
    passages?: Passage[];
    onView?: (view: TextViewRef) => void;
    sessions: ReturnType<typeof createSpecSessions>;
    part: string | LivePreviewSnapshot['bodyParts'];
    media?: ReplyMedia;
    onLink: (url: string) => void;
    onShareFile?: (path: string) => void;
    citations?: readonly InlineCitation[];
  },
) {
  const extensions = computed(() =>
    replyExtensions(
      props.citations?.length
        ? [
            ...(props.extensions ?? []),
            ...(props.citations ?? []).map((citation, index) => ({
              name: `source-${index}`,
              afterByte: citation.afterByte,
            })),
          ]
        : props.extensions,
    ),
  );
  const resolve = (url: string): ReplyImageSource | undefined => {
    if (!props.media) return;
    const artifact = props.media.artifact(url);
    if (artifact) return artifact;
    const target = chatLinkTarget(url);
    if (typeof target === 'object' && /\.(?:png|jpe?g|gif|webp|avif)$/i.test(target.path))
      return { kind: 'workspace', path: target.path };
  };
  const candidate = computed(
    () =>
      !!props.media &&
      /(?:attachment:|\/attachments\/|\.(?:png|jpe?g|gif|webp|avif)\b|%2e)/i.test(props.body),
  );
  const parsed = computed(() => {
    // Supplying a document resets TextView's incremental Markdown reader and reveal state.
    if (props.options?.streaming) return;
    const part = props.part;
    const historySpec =
      specExtensions && typeof part === 'string' && /[\x60~]{3,}[ \t]*spec\b/i.test(props.body);
    const images = candidate();
    if (!images && !historySpec) return;
    const document = TextView.parse(props.body, props.options, extensions());
    if (historySpec) {
      const offset = props.sourceOffset ?? 0;
      const cards = replySegments(part, props.body, offset).filter((s) => s.kind === 'spec');
      const nodes: TextViewCustomNode[] = [];
      collectSpecNodes(document.blocks, nodes);
      for (const note of document.footnotes ?? []) collectSpecNodes(note.children, nodes);
      if (
        nodes.length === cards.length &&
        cards.every((card, i) => card.source === nodes[i]!.text)
      ) {
        for (const [i, node] of nodes.entries()) node.data = cards[i]!.key;
      } else {
        // Only NSH understands all container fences. Ask it which opening markers
        // became cards, without changing the displayed Markdown or its byte ranges.
        let byte = offset;
        let last = 0;
        const indexed = props.body.replace(
          /(?:\x60{3,}|~{3,})[ \t]*spec(?=\s|$)/gi,
          (marker, start) => {
            byte += Buffer.byteLength(props.body.slice(last, start));
            last = start;
            return marker + ' ' + byte;
          },
        );
        const positions = TextView.parse(indexed, props.options, specExtensions);
        const tagged: TextViewCustomNode[] = [];
        collectSpecNodes(positions.blocks, tagged);
        for (const note of positions.footnotes ?? []) collectSpecNodes(note.children, tagged);
        for (const [i, node] of nodes.entries()) {
          const start = tagged[i]?.attributes?.meta?.split(' ', 1)[0];
          node.data =
            start && tagged[i]?.text === node.text
              ? part + '/spec:' + start
              : part + '/native:' + offset + ':' + i;
        }
      }
    }
    if (images && props.body.includes('tool-result-image-'))
      normalizeReplyImageAlts(document, resolve, tr('Original image'));
    const gallery = images
      ? collectReplyImages(document, resolve, platform.os === 'ios')
      : undefined;
    return { document, gallery };
  });
  const gallery = () => parsed()?.gallery;
  const open = (source: ReplyImageSource, zoomSource?: string) => {
    if (!props.media?.canPreview()) return;
    props.media.onPreviewImage({ ...replyGallery(gallery()?.sources ?? [], source), zoomSource });
  };
  const link = (url: string) => {
    const source = resolve(url);
    if (source) open(source);
    else props.onLink(url);
  };
  const renderImage: NonNullable<TextViewProps['renderImage']> = (image, context) =>
    props.media
      ? renderReplyImage(image, context, () => resolve(image.src), {
          ...props.media,
          onPreviewImage: (request) => {
            const source = resolve(image.src);
            if (source) open(source, request.zoomSource);
          },
        })
      : null;
  const markdown = (body: () => string, wholeReply: () => boolean) => {
    const markdownInput = computed(() =>
      replyMarkdownInput(body(), wholeReply() ? parsed() : undefined),
    );
    const view = signal<TextViewRef>();
    const hasPassages = computed(() => !!props.passages?.length && wholeReply());
    const plain = computed(() =>
      hasPassages()
        ? TextView.plainText(
            markdownInput().document ?? TextView.parse(body(), props.options, extensions()),
          )
        : '',
    );
    const matches = computed(() =>
      props.passages?.flatMap((passage) => {
        const range = passageRange(plain(), passage.text);
        return range ? [{ passage, range }] : [];
      }),
    );
    const matched = signal<readonly string[]>([]);
    let revealed: PassageFocus | undefined;
    effect(() => {
      const focus = matches()?.find(({ passage }) => passage.reveal);
      const current = view();
      if (
        !focus ||
        !current ||
        !matched().includes(focus.passage.id) ||
        revealed === focus.passage.reveal ||
        reduceMotion()
      )
        return;
      revealed = focus.passage.reveal;
      current.revealRange(focus.range);
    });
    return (
      <ChatMarkdown
        {...props}
        ref={(node) => {
          view.set(node);
          props.onView?.(node);
        }}
        styles={matches()?.length ? { ...props.styles, ...passageStyles() } : props.styles}
        marks={matches()?.map(({ passage }) => ({
          id: passage.id,
          title: passage.title,
          quotes: [passage.text],
          active: passage.active,
        }))}
        onMarksMatch={matches()?.length ? ({ ids }) => matched.set(ids) : undefined}
        onMarkPress={
          matches()?.length
            ? ({ id }) =>
                matches()
                  ?.find(({ passage }) => passage.id === id)
                  ?.passage.press?.()
            : undefined
        }
        extensions={extensions()}
        markdown={markdownInput().markdown}
        document={markdownInput().document}
        onLinkPress={({ url }) => link(url)}
        renderImage={candidate() ? renderImage : undefined}
        renderCustom={(node) => {
          if (node.name.startsWith('source-')) {
            const index = Number(node.name.slice(7));
            return (
              <If when={props.citations?.[index]}>
                {(citation) => <CitationChip citation={citation()} onLink={props.onLink} />}
              </If>
            );
          }
          if (node.name === 'spec')
            return (
              <SpecView
                session={
                  typeof node.data === 'string' ? props.sessions(node.data) : new SpecSession()
                }
                source={node.text ?? ''}
                streaming={!!props.options?.streaming}
                onLink={link}
                renderImage={props.media ? renderImage : undefined}
              />
            );
          const group = gallery()?.groups[Number(node.attributes?.group)];
          if (!group || (node.name !== 'reply-gallery' && node.name !== 'reply-photos'))
            return null;
          if (node.name === 'reply-photos' && group.length <= 4) {
            return (
              <View
                style={{
                  display: 'grid',
                  gridTemplateColumns:
                    group.length === 1
                      ? 'repeat(1, minmax(0, 1fr))'
                      : group.length === 3
                        ? 'repeat(3, minmax(0, 1fr))'
                        : 'repeat(2, minmax(0, 1fr))',
                  gap: 4,
                  width: '100%',
                  maxWidth: 392,
                }}
              >
                <Each of={group} key={(tile) => replyImageKey(tile.source)}>
                  {(tile) => (
                    <ReplyImage
                      source={tile().source}
                      name={tile().label || tr('Original image')}
                      initialWidth={
                        Math.min(windowSize().width, 392) /
                        (group.length === 1 ? 1 : group.length === 3 ? 3 : 2)
                      }
                      canPreview={props.media!.canPreview}
                      inlineImage={props.media!.inlineImage}
                      imageActions={props.media!.imageActions}
                      onPreviewImage={(request) => open(tile().source, request.zoomSource)}
                    />
                  )}
                </Each>
              </View>
            );
          }
          const visible = signal(new Set<number>());
          return (
            <List
              each={group}
              keyExtractor={
                node.name === 'reply-photos' ? (tile) => replyImageKey(tile.source) : undefined
              }
              horizontal
              estimatedItemSize={104}
              scrollbar={false}
              keyboardShouldPersistTaps="handled"
              style={{
                flexGrow: 0,
                height:
                  node.name === 'reply-photos'
                    ? 136
                    : 128 + 5 + Math.ceil(type.caption.lineHeight * fontScale()) + 8,
              }}
              contentStyle={{ gap: 8, paddingVertical: 4 }}
              onViewableItemsChange={({ viewableItems }) =>
                visible.set(new Set(viewableItems.map(({ index }) => index)))
              }
            >
              {(tile, index) =>
                node.name === 'reply-photos' ? (
                  <View style={{ width: 104 }}>
                    <Each of={[tile()]} key={(item) => replyImageKey(item.source)}>
                      {(item) => (
                        <ReplyImage
                          source={item().source}
                          name={item().label || tr('Original image')}
                          visible={visible().has(index())}
                          strip
                          canPreview={props.media!.canPreview}
                          inlineImage={props.media!.inlineImage}
                          imageActions={props.media!.imageActions}
                          onPreviewImage={(request) => open(item().source, request.zoomSource)}
                        />
                      )}
                    </Each>
                  </View>
                ) : (
                  <GalleryThumbnail
                    tile={tile()}
                    visible={visible().has(index())}
                    media={props.media!}
                    open={() => open(tile().source)}
                    onShareFile={props.onShareFile}
                  />
                )
              }
            </List>
          );
        }}
      />
    );
  };
  if (typeof props.part === 'string' || !specExtensions)
    return markdown(
      () => props.body,
      () => true,
    );

  const parts = computed(() => {
    const live = props.part;
    if (typeof live === 'string') return [];
    return live.flatMap(({ key, text, offset }) => replySegments(key, text, offset));
  });
  return (
    <View style={{ gap: 12 }}>
      <Each of={parts()} key={(part) => part.key}>
        {(part) => {
          const current = part();
          if (current.kind === 'markdown') {
            return markdown(
              () => (part() as typeof current).text,
              () => parts().length === 1,
            );
          }
          const card = () => part() as typeof current;
          return (
            <SpecView
              session={props.sessions(current.key)}
              source={card().source}
              streaming={!!props.options?.streaming && !card().closed}
              onLink={link}
              renderImage={props.media ? renderImage : undefined}
            />
          );
        }}
      </Each>
    </View>
  );
}

export type ReplyOutline = {
  view: TextViewRef;
  headings: readonly TextViewHeading[];
};

export type MessageDetailsAction = { label: string; onSelect: () => void };

export function MessageBody(props: {
  sessions: ReturnType<typeof createSpecSessions>;
  publishOutline?: (outline: ReplyOutline) => () => void;
  onShareFile?: (path: string) => void;
  onLink: (url: string) => void;
  row: HistoryRow;
  passages?: Passage[];
  citations?: readonly InlineCitation[];
  media?: ReplyMedia;
  share?: ReplyShare;
  selecting?: boolean;
  details?: MessageDetailsAction;
  onSelectMessages?: () => void;
  canQuote: boolean;
  onQuote: (row: HistoryRow, text: string) => void;
  onComment?: (row: HistoryRow, text: string) => void;
  onAskSide?: (row: HistoryRow, text: string) => boolean;
}) {
  const source = computed(() =>
    platform.os === 'ios' && props.row.first.sourceCitation
      ? standaloneCitation(props.row, () => TextView.parse(props.row.text))
      : undefined,
  );
  const sourceId = () =>
    props.row.first.offset > 0 || props.row.last.offset > 0 ? props.row.key : undefined;
  const document = signal<TextViewRef>();
  const outline = signal<TextViewHeading[]>();
  const rowKey = computed(() => props.row.key);
  let lastRowKey = untracked(rowKey);
  effect(() => {
    const nextKey = rowKey();
    if (nextKey === lastRowKey) return;
    lastRowKey = nextKey;
    untracked(() => outline.set(undefined));
  });
  effect(() => {
    if (props.row.first.role === 'user') return;
    const parsed = outline();
    const view = document();
    if (!parsed || !view || sourceId()) return;
    return props.publishOutline?.({ view, headings: parsed });
  });
  return (
    <QuoteSelectionArea
      row={props.row}
      quotable={isQuotable(props.row)}
      selecting={props.selecting}
      details={props.details}
      onSelectMessages={props.onSelectMessages}
      share={props.share && isFinalBody(props.row) ? props.share : undefined}
      canQuote={props.canQuote}
      onQuote={(text) => props.onQuote(props.row, text)}
      onComment={props.onComment ? (text) => props.onComment?.(props.row, text) : undefined}
      onAskSide={props.onAskSide ? (text) => !!props.onAskSide?.(props.row, text) : undefined}
    >
      <If
        when={props.row.first.role === 'user'}
        else={
          <If
            when={source()}
            else={
              <ReplyMarkdown
                sessions={props.sessions}
                part={historyBodyKey(props.row.first)}
                codeBlockActions={props.selecting ? [] : undefined}
                onView={document.set}
                passages={
                  props.passages &&
                  props.row.first.role === 'assistant' &&
                  !props.row.first.sourceCitation &&
                  isCompleteHistoryRow(props.row)
                    ? props.passages
                    : undefined
                }
                onHeadingsChange={({ headings }) =>
                  outline.set(headings.length >= 2 ? headings : undefined)
                }
                body={props.row.text}
                citations={props.citations}
                media={props.media}
                sourceId={sourceId()}
                sourceOffset={props.row.first.offset}
                styles={{
                  paragraph: { color: token('foreground'), fontSize: 16, lineHeight: 24 },
                }}
                onShareFile={props.onShareFile}
                onLink={props.onLink}
              />
            }
          >
            {(citation) => <CitationChip citation={citation()} onLink={props.onLink} standalone />}
          </If>
        }
      >
        <UserText
          text={props.row.text}
          source={sourceId() ? { id: props.row.key, offset: props.row.first.offset } : undefined}
          onLink={props.onLink}
        />
      </If>
    </QuoteSelectionArea>
  );
}

export function QuoteSelectionArea(props: {
  row: Pick<HistoryRow, 'key' | 'text'>;
  quotable: boolean;
  selecting?: boolean;
  details?: MessageDetailsAction;
  onSelectMessages?: () => void;
  share?: ReplyShare;
  canQuote: boolean;
  onQuote: (text: string) => void;
  onComment?: (text: string) => void;
  onAskSide?: (text: string) => boolean;
  children: JSX.Element;
}) {
  const selection = signal<{ key: string; body: string; text: string } | null>(null);
  const selectedExcerpt = () => {
    const selected = selection();
    return selected?.key === props.row.key && selected.body === props.row.text && props.quotable
      ? selected.text
      : '';
  };
  let area: ViewRef | undefined;
  // UIKit retains the presented action IDs; rebinding contextMenu retires them in NSH.
  const showMenu = computed(() => !props.selecting && props.quotable);
  const quoteEnabled = computed(() => props.canQuote);
  const canComment = computed(() => !!props.onComment);
  const detailsLabel = computed(() => props.details?.label);
  const canSelectMessages = computed(() => !!props.onSelectMessages);
  const canShare = computed(() => !!props.share);
  const canAskSide = computed(() => !!props.onAskSide);
  const quoteSelection = () => {
    const text = selectedExcerpt();
    if (text && !props.selecting && props.canQuote) props.onQuote(text);
  };

  const askSide = () => {
    const text = trimHostWhitespace(selectedExcerpt());
    if (text && props.onAskSide?.(text)) {
      selection.set(null);
      area?.clearSelection();
    }
  };

  return (
    <View>
      <View
        ref={(ref) => (area = ref)}
        selectable={!props.selecting}
        ios={{ detectSelectionData: true }}
        onSelectionChange={({ text }) => {
          const excerpt = trimHostWhitespace(text);
          selection.set(excerpt ? { key: props.row.key, body: props.row.text, text } : null);
        }}
        contextMenu={
          showMenu()
            ? [
                { role: 'copy' },
                { role: 'selectAll' },
                { type: 'separator' },
                {
                  label: tr('Quote selection'),
                  symbol: 'quote.bubble',
                  disabled: !quoteEnabled(),
                  onSelect: quoteSelection,
                },
                ...(canComment()
                  ? [
                      {
                        label: tr('Comment on selection…'),
                        symbol: 'text.bubble',
                        onSelect: () => {
                          const text = selectedExcerpt();
                          if (!text) return;
                          selection.set(null);
                          area?.clearSelection();
                          props.onComment?.(text);
                        },
                      },
                    ]
                  : []),
                ...(detailsLabel()
                  ? [
                      {
                        label: detailsLabel()!,
                        symbol: 'info.circle',
                        onSelect: () => props.details?.onSelect(),
                      },
                    ]
                  : []),
                ...(canSelectMessages()
                  ? [
                      {
                        label: tr('Select messages'),
                        symbol: 'checkmark.circle',
                        onSelect: () => props.onSelectMessages?.(),
                      },
                    ]
                  : []),
                ...(canShare()
                  ? [
                      {
                        label: tr('Share or export selection…'),
                        symbol: 'square.and.arrow.up',
                        onSelect: () => {
                          const text = selectedExcerpt();
                          selection.set(null);
                          area?.clearSelection();
                          void props.share?.onSelection(text);
                        },
                      },
                    ]
                  : []),
                ...(canAskSide()
                  ? [
                      {
                        label: tr('Ask Side Question'),
                        symbol: 'arrow.turn.down.right',
                        onSelect: askSide,
                      },
                    ]
                  : []),
              ]
            : undefined
        }
      >
        {props.children}
      </View>
      <If when={!props.selecting && selectedExcerpt()}>
        <Button
          accessibilityLabel={tr('Quote selection')}
          disabled={!props.canQuote}
          onPress={quoteSelection}
          class="active:opacity-60 disabled:opacity-45"
          style={{
            alignSelf: 'flex-start',
            minHeight: 44,
            minWidth: 44,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
          }}
        >
          <Icon name="quote" color={token('muted-foreground')} size={16} />
          <Text style={{ ...type.footnote, color: token('foreground') }}>
            {tr('Quote selection')}
          </Text>
        </Button>
      </If>
    </View>
  );
}

const replyActionStyle = {
  borderRadius: 22,
  width: 44,
  height: 44,
  justifyContent: 'center',
  alignItems: 'center',
} as const;

type QuoteMessage = (row: HistoryRow, text: string, combined?: readonly HistoryRow[]) => boolean;

export function createReplyActions(
  turn: () => { bodies: readonly HistoryRow[]; folded?: AgentHistoryChunk },
  load: (
    anchor: AgentHistoryChunk,
    bodies: readonly HistoryRow[],
  ) => Promise<HistoryRow[] | undefined>,
  limitReached: () => boolean,
  canLoad: () => boolean,
) {
  const sources = computed(() => turn().bodies.filter(isQuotable));
  const canQuote = () =>
    sources().length > 0 &&
    !limitReached() &&
    (turn().folded !== undefined ? canLoad() : sources().every(isCompleteHistoryRow));
  const canCopy = () => {
    const { bodies, folded } = turn();
    return (
      bodies.length > 0 && (folded !== undefined ? canLoad() : bodies.every(isCompleteHistoryRow))
    );
  };
  const withReply = async (action: (bodies: readonly HistoryRow[]) => void | Promise<void>) => {
    try {
      const { bodies, folded } = turn();
      const rows = folded ? await load(folded, bodies) : bodies;
      if (rows?.length && rows.every(isCompleteHistoryRow)) await action(rows);
    } catch (cause) {
      showToast(cause instanceof Error ? cause.message : String(cause));
    }
  };
  const quoteReply = (onQuote: QuoteMessage) => {
    if (!canQuote()) return;
    void withReply((bodies) => {
      const rows = bodies.filter(isQuotable);
      if (rows.length)
        onQuote(
          rows[0],
          rows.map((row) => row.text).join('\n\n'),
          rows.length > 1 ? rows : undefined,
        );
    });
  };
  return { sources, canQuote, canCopy, withReply, quoteReply };
}

export function ReplyActions(props: {
  sender: string;
  enabled: boolean;
  menuEnabled?: boolean;
  senderInset?: number;
  bottomMenu?: boolean;
  preserveMenuSpace?: boolean;
  children?: JSX.Element;
  drag: (view: ViewRef) => void;
  details: MessageDetailsAction;
  bodies: readonly HistoryRow[];
  share?: ReplyShare;
  onSelectMessages?: () => void;
  actions: ReturnType<typeof createReplyActions>;
  onQuote: QuoteMessage;
  onAskSide?: () => void;
  fork?: { disabled: boolean; onPress: () => void };
}) {
  const { sources, canQuote, canCopy, withReply, quoteReply } = props.actions;
  const copy = createTextCopy();
  const copyReply = () =>
    void withReply((bodies) => copy(bodies.map((row) => row.text).join('\n\n'), tr('Copied')));
  const items = computed(() => {
    const menu: MenuButtonItem[] = [];
    if (sources().length)
      menu.push({
        id: 'quote',
        label: tr('Add to quotes'),
        icon: 'quote.bubble',
        disabled: !canQuote(),
      });
    menu.push({ id: 'copy', label: tr('Copy reply'), icon: 'doc.on.doc', disabled: !canCopy() });
    menu.push({ id: 'details', label: props.details.label, icon: 'info.circle' });
    if (props.share)
      menu.push({
        id: props.share.id,
        label: tr('Share or export full reply…'),
        icon: 'square.and.arrow.up',
      });
    if (props.onAskSide)
      menu.push({ id: 'ask-side', label: tr('Ask Side Question'), icon: 'arrow.turn.down.right' });
    if (props.fork)
      menu.push({
        id: 'fork',
        label: tr('Fork from this turn'),
        icon: 'arrow.triangle.branch',
        disabled: props.fork.disabled,
      });
    if (props.onSelectMessages)
      menu.push({ id: 'select-multiple', label: tr('Select messages'), icon: 'checkmark.circle' });
    return menu;
  });
  const more = computed(() => moreReplyMenuItems(items(), props.share?.id));
  const select = ({ id }: { id: string }) => {
    if (id === 'quote') quoteReply(props.onQuote);
    else if (id === props.share?.id) void props.share.onSelect();
    else if (id === 'copy') copyReply();
    else if (id === 'details') props.details.onSelect();
    else if (id === 'ask-side') props.onAskSide?.();
    else if (id === 'fork' && props.fork && !props.fork.disabled) props.fork.onPress();
    else if (id === 'select-multiple') props.onSelectMessages?.();
  };
  const voiceOver = messageActions(items, select);
  const menuEnabled = () => props.menuEnabled ?? props.enabled;
  const sender = () => (
    <View
      accessible
      accessibilityActions={menuEnabled() ? voiceOver.actions() : undefined}
      onAccessibilityAction={menuEnabled() ? voiceOver.perform : undefined}
      style={{
        minHeight: spacing.rowMinHeight,
        paddingLeft: props.senderInset,
        justifyContent: 'center',
      }}
    >
      <Text style={{ ...type.caption, color: token('muted-foreground') }}>{props.sender}</Text>
    </View>
  );
  const toolbar = () => (
    <View style={{ flexDirection: 'row', alignItems: 'center', alignSelf: 'flex-start' }}>
      <If when={props.enabled}>
        <Button
          accessibilityLabel={tr('Copy reply')}
          style={replyActionStyle}
          onPress={copyReply}
          disabled={!canCopy()}
          accessibilityActions={props.bottomMenu ? voiceOver.actions() : undefined}
          onAccessibilityAction={props.bottomMenu ? voiceOver.perform : undefined}
        >
          <Icon name="copy" color={token('muted-foreground')} size={18} />
        </Button>
        <If when={props.share}>
          {(share) => (
            <Button
              accessibilityLabel={tr('Share or export full reply…')}
              style={replyActionStyle}
              onPress={() => void share().onSelect()}
            >
              <Icon name="share" color={token('muted-foreground')} size={18} />
            </Button>
          )}
        </If>
      </If>
      <MenuButton
        accessibilityLabel={tr('More')}
        style={replyActionStyle}
        activeStyle={{ backgroundColor: token('row-pressed') }}
        items={props.enabled ? more() : items()}
        onSelect={select}
      >
        <Icon name="more" color={token('muted-foreground')} size={20} />
      </MenuButton>
    </View>
  );
  // Keep UIKit's long press and drag off selectable text. Limit the hit area to the controls.
  const menu = (trigger: JSX.Element) => (
    <View ref={props.drag} style={{ alignSelf: props.bottomMenu ? 'flex-start' : 'stretch' }}>
      <ContextMenu
        trigger={trigger}
        preview={
          <View style={{ width: 276, padding: 16, gap: 6, backgroundColor: token('surface') }}>
            <Text style={{ ...type.caption, color: token('muted-foreground') }}>
              {props.sender}
            </Text>
            <Text
              style={{
                ...type.body,
                color: token('foreground'),
                numberOfLines: 4,
                textOverflow: 'ellipsis',
              }}
            >
              {(sources().at(-1) ?? props.bodies.at(-1))?.text.slice(0, 256)}
            </Text>
          </View>
        }
        items={items()}
        onSelect={select}
      />
    </View>
  );
  return (
    <>
      <If when={!props.bottomMenu}>
        <If when={menuEnabled()} else={sender()}>
          {menu(sender())}
        </If>
      </If>
      {props.children}
      <If
        when={props.bottomMenu && menuEnabled() && props.enabled}
        else={
          <If
            when={props.enabled || (props.bottomMenu && menuEnabled())}
            else={
              <If when={props.bottomMenu && props.preserveMenuSpace}>
                <View style={{ height: spacing.rowMinHeight }} />
              </If>
            }
          >
            {toolbar()}
          </If>
        }
      >
        {menu(toolbar())}
      </If>
    </>
  );
}

export function HistoryQuotes(props: {
  sessionId: string;
  quotes: SentQuote[];
  onLocate?: (quote: SentQuote) => void;
}) {
  const canLocate = (entry: SentQuote) =>
    !!props.onLocate && canLocateSentQuote(entry, props.sessionId);
  return (
    <Each of={props.quotes}>
      {(entry) => (
        <View
          role={canLocate(entry()) ? 'button' : undefined}
          accessibilityLabel={
            canLocate(entry())
              ? tr('Show original: {text}', { text: entry().text.slice(0, 80) })
              : undefined
          }
          onPress={canLocate(entry()) ? () => props.onLocate?.(entry()) : undefined}
          class={canLocate(entry()) ? 'active:opacity-70' : ''}
          style={{
            minHeight: canLocate(entry()) ? 44 : undefined,
            paddingLeft: 8,
            paddingVertical: 2,
            gap: 2,
            borderLeftWidth: 3,
            borderLeftColor: token('muted-foreground'),
          }}
        >
          <Text
            style={{
              ...type.caption,
              fontWeight: '600',
              color: token('foreground'),
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {entry().label || tr('Quote')}
          </Text>
          <Text
            style={{
              ...type.footnote,
              color: entry().note ? token('muted-foreground') : token('foreground'),
              numberOfLines: 3,
              textOverflow: 'ellipsis',
            }}
          >
            {entry().text + (entry().truncated ? '…' : '')}
          </Text>
          <If when={entry().note}>
            {(note) => (
              <Text
                style={{
                  ...type.body,
                  color: token('foreground'),
                }}
              >
                {note().text + (note().truncated ? '…' : '')}
              </Text>
            )}
          </If>
        </View>
      )}
    </Each>
  );
}

export function QuoteReturnButton(props: {
  latest: 'absent' | 'arrow' | 'unread';
  seeking: boolean;
  onPress: () => void;
}) {
  const offset = createAnimatedValue(0);
  effect(() => {
    const x = props.latest === 'arrow' ? 16 : 0;
    if (props.latest === 'absent' || reduceMotion()) offset.set(x);
    else void offset.timing(x, { duration: motion.normal, easing: 'easeOut' });
  });
  return (
    <Button
      accessibilityLabel={props.seeking ? tr('Cancel') : tr('Back to reading position')}
      onPress={props.onPress}
      activeStyle={
        useLiquidGlass() ? undefined : { backgroundColor: token('glass-action-pressed-bg') }
      }
      style={{
        ...glassSurfaceStyle(22, { interactive: true }),
        transform: [{ translateX: offset }],
        width: 44,
        height: 44,
        alignItems: 'center',
        justifyContent: 'center',
      }}
    >
      <Icon
        name={props.seeking ? 'close' : 'returnToReading'}
        color={token('glass-foreground')}
        size={18}
      />
    </Button>
  );
}

type DraftItem = DraftQuote | DraftLink;

export const draftQuoteHeight = () =>
  Math.max(
    spacing.rowMinHeight,
    Math.ceil((type.caption.lineHeight + type.footnote.lineHeight) * fontScale()) + 8,
  );

export function DraftQuoteStrip(props: {
  items: readonly DraftItem[];
  selected?: DraftItem['id'];
  onSelect: (id: DraftItem['id']) => void;
  sheet: boolean;
  onShowAll: () => void;
  onLocate?: (quote: DraftQuote) => void;
  disabled?: boolean;
  requireQuote?: boolean;
  onClearQuotes: () => void;
  onRemoveQuote: (id: number) => void;
  onEditQuote?: (quote: DraftQuote) => void;
  onRemoveLink: (id: string) => void;
  onAskSide?: () => void;
}) {
  const width = signal(0);
  const index = computed(() =>
    Math.max(
      0,
      props.items.findIndex((item) => item.id === props.selected),
    ),
  );
  const pageLabel = () => formatCount(index() + 1) + '/' + formatCount(props.items.length);
  const count = () => props.items.filter((item) => 'reference' in item).length;
  const grouped = platform.os === 'ios' && props.sheet;
  const rowPressStyle = () =>
    grouped ? { backgroundColor: token('row-pressed') } : glassContentPressStyle();
  const row = (read: () => DraftItem, position: () => number) => {
    const item = read();
    const note = () => {
      const current = read();
      return 'reference' in current ? current.reference.note : undefined;
    };
    const quote = 'reference' in item ? item : undefined;
    const title = 'reference' in item ? item.reference.label || tr('Quote') : tr('Side Question');
    const text = 'reference' in item ? item.reference.text : item.title;
    const jump = () =>
      quote &&
      props.onLocate &&
      (quote.anchor ||
        (platform.os === 'ios' &&
          (quote.reference.sourceMessageId || quote.reference.sourceTurnId)));
    const editable = grouped && quote && props.onEditQuote;
    const edit = () => {
      const current = read();
      if ('reference' in current) props.onEditQuote?.(current);
    };
    const preview = () => (
      <View style={{ flex: 1, minWidth: 0, gap: grouped ? 4 : 1 }}>
        <Text
          style={{
            ...type.caption,
            color: token(grouped ? 'muted-foreground' : 'glass-accent'),
            numberOfLines: 1,
            textOverflow: 'ellipsis',
          }}
        >
          {editable ? '#' + formatCount(position() + 1) + ' · ' + title : title}
        </Text>
        <Text
          style={{
            ...type.footnote,
            color: token(
              editable || (props.sheet && note())
                ? 'muted-foreground'
                : grouped
                  ? 'foreground'
                  : 'glass-foreground',
            ),
            numberOfLines: props.sheet ? 2 : 1,
            textOverflow: 'ellipsis',
          }}
        >
          {props.sheet ? text : note() || text}
        </Text>
        <If when={editable && !note()}>
          <Text style={{ ...type.body, color: token('primary') }}>{tr('Add comment')}</Text>
        </If>
        <If when={props.sheet && note()}>
          {(note) => (
            <Text
              style={{
                ...type.body,
                color: token('foreground'),
                numberOfLines: editable ? 3 : 4,
                textOverflow: 'ellipsis',
              }}
            >
              {note()}
            </Text>
          )}
        </If>
      </View>
    );

    if (editable) {
      let previous = untracked(note);
      const highlight = createAnimatedValue(0);
      effect(() => {
        const next = note();
        if (next === previous) return;
        previous = next;
        if (reduceMotion()) return;
        void highlight.timing(1, { duration: motion.hoverOut }).then(({ finished }) => {
          if (finished) void highlight.timing(0, { duration: motion.feedbackMin });
        });
      });
      return (
        <ContextMenu
          disabled={props.disabled}
          items={[
            {
              id: 'remove',
              label: tr('Remove quote: {text}', { text: text.slice(0, 80) }),
              icon: 'trash',
              destructive: true,
              disabled: props.requireQuote && count() === 1,
            },
          ]}
          onSelect={() => props.onRemoveQuote(quote.id)}
          trigger={
            <View style={{ flexDirection: 'row', alignItems: 'center' }}>
              <View
                style={{
                  position: 'absolute',
                  top: 0,
                  left: 0,
                  right: 0,
                  bottom: 0,
                  pointerEvents: 'none',
                  backgroundColor: token('primary-tint'),
                  opacity: highlight,
                }}
              />
              <Button
                testID="chat-edit-quote-comment"
                accessibilityLabel={[
                  note() ? tr('Edit comment') : tr('Add comment'),
                  formatCount(position() + 1),
                  title,
                  text.slice(0, 80),
                  note()?.slice(0, 80),
                ]
                  .filter(Boolean)
                  .join(' · ')}
                disabled={props.disabled}
                onPress={edit}
                style={{
                  flex: 1,
                  minWidth: 0,
                  minHeight: spacing.rowMinHeight,
                  padding: 12,
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 8,
                }}
              >
                <View
                  style={{
                    width: 3,
                    alignSelf: 'stretch',
                    borderRadius: 2,
                    backgroundColor: token(note() ? 'primary' : 'separator'),
                  }}
                />
                {preview()}
                <Icon name="chevronRight" size={16} color={token('muted-foreground')} />
              </Button>
              <If when={jump()}>
                <Button
                  accessibilityLabel={tr('Show original: {text}', { text: text.slice(0, 80) })}
                  disabled={props.disabled}
                  onPress={() => props.onLocate?.(quote)}
                  style={{ width: 44, height: 44, alignItems: 'center', justifyContent: 'center' }}
                >
                  <Icon name="arrowUpRight" size={18} color={token('primary')} />
                </Button>
              </If>
            </View>
          }
        />
      );
    }
    return (
      <View
        style={{
          width: props.sheet ? '100%' : width(),
          minHeight: draftQuoteHeight(),
          padding: grouped ? 12 : undefined,
          flexDirection: 'row',
          alignItems: 'center',
        }}
      >
        <View
          style={{
            width: 3,
            alignSelf: 'stretch',
            marginVertical: grouped ? 0 : 5,
            marginRight: 8,
            borderRadius: 2,
            backgroundColor: token(grouped ? 'primary' : 'glass-accent'),
          }}
        />
        <If when={jump() || !props.sheet} else={preview()}>
          <Button
            accessibilityLabel={
              jump()
                ? tr('Show original: {text}', { text: text.slice(0, 80) })
                : title + ' · ' + text.slice(0, 80)
            }
            accessibilityValue={!props.sheet && note() ? { text: note()?.slice(0, 80) } : undefined}
            disabled={props.disabled}
            onPress={() => (jump() ? props.onLocate!(quote!) : props.onShowAll())}
            activeStyle={rowPressStyle()}
            style={{
              flex: 1,
              minWidth: 0,
              minHeight: 44,
              flexDirection: 'row',
              alignItems: 'center',
              borderRadius: spacing.controlRadius,
            }}
          >
            {preview()}
          </Button>
        </If>
        <If when={quote && props.onEditQuote}>
          <Button
            testID="chat-edit-quote-comment"
            accessibilityLabel={note() ? tr('Edit comment') : tr('Add comment')}
            disabled={props.disabled}
            onPress={edit}
            activeStyle={rowPressStyle()}
            style={{
              width: 44,
              height: 44,
              borderRadius: 22,
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="chat" size={18} color={token(note() ? 'glass-accent' : 'glass-muted')} />
          </Button>
        </If>
        <Button
          accessibilityLabel={
            'reference' in item
              ? tr('Remove quote: {text}', { text: text.slice(0, 80) })
              : tr('Remove conversation link: {title}', { title: text })
          }
          disabled={props.disabled || (props.requireQuote && !!quote && count() === 1)}
          onPress={() =>
            'reference' in item ? props.onRemoveQuote(item.id) : props.onRemoveLink(item.id)
          }
          activeStyle={rowPressStyle()}
          style={{
            width: 44,
            height: 44,
            borderRadius: 22,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon
            name="close"
            size={16}
            color={token(grouped ? 'muted-foreground' : 'glass-muted')}
          />
        </Button>
      </View>
    );
  };
  if (grouped)
    return (
      <InsetGroup>
        <Each of={props.items} key={(item) => item.id}>
          {(item, index) => (
            <>
              <If when={index() > 0}>
                <GroupDivider />
              </If>
              {row(item, index)}
            </>
          )}
        </Each>
      </InsetGroup>
    );
  if (props.sheet)
    return (
      <View style={{ gap: 8 }}>
        <Each of={props.items} key={(item) => item.id}>
          {(item, index) => row(item, index)}
        </Each>
        <View
          style={{
            flexDirection: 'row',
            flexWrap: 'wrap',
            alignItems: 'center',
            justifyContent: 'space-between',
          }}
        >
          <If when={props.onAskSide}>
            <ActionButton
              title={tr('Ask Side Question')}
              variant="quiet"
              compact
              minHeight={44}
              onPress={() => props.onAskSide?.()}
            />
          </If>
          <If when={count() > 1 && !props.requireQuote}>
            <MenuButton
              accessibilityLabel={tr('More')}
              items={[
                {
                  id: 'clear',
                  label: tr('Clear all quotes'),
                  icon: 'trash',
                  destructive: true,
                  disabled: props.disabled,
                },
              ]}
              onSelect={props.onClearQuotes}
              style={{ width: 44, height: 44, alignItems: 'center', justifyContent: 'center' }}
            >
              <Icon name="more" size={20} color={token('primary')} />
            </MenuButton>
          </If>
        </View>
      </View>
    );
  const layout = () => JSON.stringify([width(), ...props.items.map((item) => item.id)]);
  return (
    <View
      testID="chat-draft-quotes"
      style={{ flexDirection: 'row', alignItems: 'center', height: draftQuoteHeight() }}
    >
      <View
        style={{ flex: 1, minWidth: 0, height: draftQuoteHeight() }}
        onLayout={({ bounds }) => width.set(bounds.size.width)}
      >
        <If when={width() > 0}>
          <Each of={[layout()]} key={(key) => key}>
            {() => (
              <Scroll
                testID="chat-draft-quote-scroll"
                horizontal
                pagingEnabled
                scrollable={props.items.length > 1}
                bounces={false}
                scrollsToTop={false}
                scrollbar={false}
                keyboardShouldPersistTaps="handled"
                style={{ flex: 1 }}
                contentOffset={{ x: index() * width() }}
                onScrollEnd={({ offset }) => {
                  const item = props.items[Math.round(offset.x / width())];
                  if (item) props.onSelect(item.id);
                }}
              >
                <Each of={props.items} key={(item) => item.id}>
                  {(item, index) => row(item, index)}
                </Each>
              </Scroll>
            )}
          </Each>
        </If>
      </View>
      <Button
        testID="chat-quote-overview"
        accessibilityLabel={tr('Quote') + ' · ' + pageLabel()}
        pressScale={platform.os === 'ios' ? 'default' : 'none'}
        onPress={props.onShowAll}
        activeStyle={glassContentPressStyle()}
        style={{
          minWidth: 44,
          minHeight: 44,
          borderRadius: 22,
          alignItems: 'center',
          justifyContent: 'center',
        }}
      >
        <If
          when={props.items.length > 1}
          else={<Icon name="more" size={18} color={token('glass-muted')} />}
        >
          {platform.os === 'ios' ? (
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 4,
                minHeight: 28,
                borderRadius: spacing.pillRadius,
                paddingHorizontal: 8,
                backgroundColor: token('surface-muted'),
                borderWidth: spacing.hairline,
                borderColor: token('separator'),
              }}
            >
              <Text
                style={{
                  ...type.caption,
                  fontVariant: ['tabular-nums'],
                  color: token('glass-accent'),
                }}
              >
                {pageLabel()}
              </Text>
              <Icon name="sections" size={14} color={token('glass-accent')} />
            </View>
          ) : (
            <Text style={{ ...type.caption, color: token('glass-accent') }}>{pageLabel()}</Text>
          )}
        </If>
      </Button>
    </View>
  );
}
