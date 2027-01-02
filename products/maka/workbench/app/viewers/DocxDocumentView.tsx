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

import type { Bounds, JSX, ViewRef } from 'nsh';
import {
  Clipboard,
  cleanup,
  effect,
  Overlay,
  inputAction,
  keymap,
  openUrl,
  platform,
  Scroll,
  signal,
  Text,
  View,
} from 'nsh';
import { Presence, TextView, type TextViewVisibleBlocksEvent } from 'nsh/base';
import {
  buildDocxQuote,
  docxQuoteRanges,
  docxTextMap,
  type DocxSelection,
} from '../stageFileQuote';
import { createSelectionEditor, type SelectionAsk, type Snapshot } from './SelectionAsk';
import { codeBlockStyles } from '../codeBlockLook';
import type { Output } from '../host';
import { InlineCallout } from '../Feedback';
import { Icon } from '../Icon';
import { handleTextViewLinkContextMenuSelect, textViewLinkContextMenu } from '../LinkContextMenu';
import { tr } from '../locale';
import { hasOpenModalSurface } from '../ModalDialog';
import { formatCount } from '../numberFormat';
import { errorText, renderText } from '../text';
import { toast } from '../toastStore';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  overlayMotionConfig,
  type ResolvedTheme,
  resolveButtonRecipe,
  resolveControlFocusStyle,
  resolveControlStyle,
  Tooltip,
  useResolvedTheme,
} from '@maka-agent/ui';
import { appearance } from '../appearance';

export type DocxFileView = {
  kind: 'docx';
  version: string;
  rangeVersion: string;
  bytes: number;
  markdown: string;
  title?: string;
  author?: string;
  paragraphCount: number;
  wordCount: number;
  truncated: boolean;
};

export type DocxPreviewOutput = Output<'agent', 'readDocxPreview'>;
export type DocxInvalidReason = Extract<DocxPreviewOutput, { kind: 'invalid' }>['reason'];

export type DocxErrorView =
  | { kind: 'docx_error'; errorKind: 'encrypted'; bytes: number }
  | {
      kind: 'docx_error';
      errorKind: 'invalid';
      bytes: number;
      reason: DocxInvalidReason;
    };

export function isDocxFileName(name: string): boolean {
  return /\.docx$/i.test(name.trim());
}

export function isSafeDocxLinkUrl(url: string): boolean {
  const trimmed = url.trim();
  return /^(?:https?:\/\/|mailto:)/i.test(trimmed);
}

const tableRule = (theme: ResolvedTheme, top: number) => ({
  paddingHorizontal: 16,
  borderTopWidth: top,
  borderRightWidth: 0,
  borderBottomWidth: 0,
  borderColor: theme.dark ? theme.colors.line : theme.colors.raised,
});

const docxReadingStyle = (theme: ResolvedTheme) => {
  const base = theme.terminal
    ? { fontSize: FONT_SIZES.body, lineHeight: 16 }
    : {
        fontSize: FONT_SIZES.body,
        fontWeight: FONT_WEIGHTS.regular,
        lineHeight: appearance.chatLineSpacing() === 'compact' ? 20 : 22.4,
      };
  const spacing = theme.typography.letterSpacing;
  return spacing ? { ...base, letterSpacing: spacing } : base;
};

function hasMatchingLeadingHeading(markdown: string, title: string): boolean {
  const firstLine = markdown.trimStart().split(/\r?\n/, 1)[0]?.trim() ?? '';
  if (!firstLine.startsWith('#')) return false;
  const headingText = firstLine.replace(/^#+\s*/, '').trim();
  return headingText.toLowerCase() === title.trim().toLowerCase();
}

const docxOptions = {
  preserveLineBreaks: false,
  html: false,
  images: false,
  math: false,
  alerts: false,
};

type Passage = DocxSelection & {
  page: DocxFileView;
  bounds?: Bounds;
  pageBounds?: Bounds;
};

function createDocxAsk(ask: SelectionAsk, view: () => DocxFileView, title: () => string) {
  const q = ask.question;
  const selected = signal<Passage | null>(null);
  const available = signal(0);
  const focused = signal(false);
  const matches = (s: Snapshot) => s.kind === 'docx' && s.page === view();
  let area: ViewRef | undefined;
  let offset = 0;
  let visible: TextViewVisibleBlocksEvent = {};
  let webAnchor: TextViewVisibleBlocksEvent | undefined;
  let previousAnchor: TextViewVisibleBlocksEvent | undefined;
  let dragging = false;
  let pressed: Passage | null = null;
  let clearTimer: ReturnType<typeof setTimeout> | undefined;
  let textMap: ReturnType<typeof docxTextMap> | undefined;
  const editor = createSelectionEditor(ask, matches, () => area?.focus());
  const canOpen = () => ask.current() && !q.editing() && editor.mode() !== 'unavailable';
  const clear = () => {
    clearTimeout(clearTimer);
    pressed = null;
    selected.set(null);
  };
  const reset = () => {
    clear();
    area?.clearSelection();
  };
  cleanup(clear);
  effect(() => {
    q.generation();
    view();
    textMap = undefined;
    reset();
    editor.error.set('');
  });
  effect(() => {
    const s = q.snapshot();
    if (!ask.current() || (s && !matches(s))) {
      reset();
      q.verification.set(null);
      editor.close();
    }
  });
  const marks = () => {
    const s = q.snapshot();
    return s?.kind === 'docx' && matches(s) ? s : null;
  };
  const open = () => {
    const passage = selected();
    if (!passage || (pressed && pressed !== passage) || passage.page !== view() || !canOpen())
      return;
    reset();
    const quote = buildDocxQuote(ask.source, passage.text);
    if (!quote) {
      editor.error.set(tr('Selection exceeds 4,000 bytes. Select less text.'));
      return;
    }
    if (!textMap) {
      const document = TextView.parse(passage.page.markdown, docxOptions);
      textMap = docxTextMap(
        title(),
        document.blocks.map((block) =>
          block.type === 'paragraph' &&
          block.content.length === 1 &&
          block.content[0]?.type === 'text'
            ? block.content[0].text
            : TextView.plainText({ blocks: [block] }),
        ),
        document.blocks,
        platform.idiom === 'terminal',
      );
    }
    const ranges = docxQuoteRanges(textMap, passage);
    if (!ranges) {
      editor.error.set(tr('Could not verify the entire selection. Select less text.'));
      return;
    }
    // A TextView table scrolls independently of the document viewport.
    const { rows, offset: bodyStart } = textMap;
    const range = ranges.body[0];
    const table =
      passage.anchor || passage.focus
        ? [passage.anchor, passage.focus].some((end) => end && rows[Number(end.key)]?.table)
        : range &&
          rows.some(
            (row) =>
              row.table && row.start < bodyStart + range.end && row.end > bodyStart + range.start,
          );
    const b = !table && (ranges.title.length || range) ? passage.bounds : null;
    editor.point.set(
      b
        ? { x: b.origin.x, y: b.origin.y + b.size.height - offset, top: b.origin.y - offset }
        : null,
    );
    q.accepted.set(false);
    q.snapshot.set({ kind: 'docx', page: passage.page, quote, ...ranges });
  };
  effect(() => {
    if (!focused() || !selected() || !canOpen() || hasOpenModalSurface()) return;
    cleanup(keymap.bind('enter', open, { when: 'notEditing', forFocus: true }));
    cleanup(keymap.bind('escape', reset, { when: 'notEditing', forFocus: true }));
  });
  const label = () => tr('Ask about selected text in {source}', { source: ask.source });
  const floatingBounds = () => (platform.idiom !== 'terminal' ? selected()?.pageBounds : null);
  const button = (floating: boolean) => {
    const iconOnly = () => !floating && available() < 150;
    return (
      <View tooltip={<Tooltip content={label()} />}>
        <Button
          emphasis="primary"
          size="sm"
          accessibilityLabel={floating ? label() : tr('Ask about selection')}
          label={iconOnly() ? undefined : floating ? tr('Ask') : tr('Ask about selection')}
          icon={floating || iconOnly() ? 'conversation' : undefined}
          onPressDown={() => {
            clearTimeout(clearTimer);
            pressed = selected();
          }}
          onPressUp={() => {
            clearTimeout(clearTimer);
            clearTimer = setTimeout(clear, 0);
          }}
          onPress={open}
        />
      </View>
    );
  };
  const dock = () => {
    const current = selected();
    if (current && !pressed) selected.set({ ...current, bounds: undefined, pageBounds: undefined });
    editor.point.set(null);
  };
  return {
    editor,
    marks,
    focused,
    dock,
    visible(event: TextViewVisibleBlocksEvent) {
      visible = event;
    },
    bind(node: ViewRef) {
      area = node;
      offset = 0;
      visible = {};
      webAnchor = undefined;
      previousAnchor = undefined;
      dragging = false;
    },
    // NSH Web routes link presses to the link. Touch capture runs first, but only the press reports Shift.
    begin() {
      previousAnchor = webAnchor;
      webAnchor = visible;
    },
    press(shift: boolean) {
      if (shift) webAnchor = previousAnchor;
    },
    select(page: DocxFileView, event: Omit<Passage, 'page'> & { dragging: boolean }) {
      if (view() !== page || !ask.current() || q.editing() || !ask.delivery) return;
      const wasDragging = dragging;
      dragging = event.dragging;
      if (!event.text) {
        // NSH can clear the selection just before the button's press-down in the same turn.
        if (!pressed && selected()) {
          clearTimeout(clearTimer);
          clearTimer = setTimeout(clear, 0);
        }
        return;
      }
      if (pressed) return;
      clear();
      if (event.dragging === false && event.text.trim()) {
        editor.error.set('');
        q.accepted.set(false);
        selected.set({
          page,
          ...visible,
          ...event,
          webWindow:
            webAnchor && (webAnchor !== visible ? 'recycled' : wasDragging ? 'stable' : undefined),
        });
        if (platform.idiom === 'desktop' && canOpen() && !hasOpenModalSurface()) area?.focus();
      }
    },
    resize({ size }: Bounds) {
      if (editor.resize(size.width, size.height)) dock();
    },
    scroll(y: number) {
      if (offset !== y) {
        offset = y;
        dock();
      }
    },
    toolbar: () => (
      <View
        style={{ flex: 1, minWidth: ask.delivery ? 32 : 0, alignItems: 'flex-end' }}
        onLayout={({ bounds }) => available.set(bounds.size.width)}
      >
        <If when={canOpen() && !!selected() && !floatingBounds()}>{button(false)}</If>
      </View>
    ),
    floating: () => (
      <If when={canOpen() ? floatingBounds() : null}>
        {(bounds) => {
          const anim = overlayMotionConfig(useResolvedTheme(), 'top', 'center');
          return (
            <Overlay
              anchor={bounds()}
              placement="top"
              align="center"
              offset={8}
              margin={8}
              onCancel={reset}
              style={{ backgroundColor: 'transparent', pointerEvents: 'box-none' }}
            >
              <Presence when style={anim.style} startingStyle={anim.startingStyle}>
                {button(true)}
              </Presence>
            </Overlay>
          );
        }}
      </If>
    ),
  };
}

export function DocxDocumentView(props: {
  ask: SelectionAsk;
  view(): DocxFileView;
  onRefresh?: () => void;
  openInDefaultApp?: () => Promise<void>;
  statusBanner?: JSX.Element;
  externalPathLabel?: JSX.Element;
  askButton?: JSX.Element;
  revealButton?: JSX.Element;
  openExternalButton?: JSX.Element;
}) {
  const copying = signal(false);
  const copiedVersion = signal<string | null>(null);
  let mounted = true;
  let copiedTimer: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => {
    mounted = false;
    clearTimeout(copiedTimer);
  });

  const copyDocument = inputAction(async () => {
    const doc = props.view();
    if (copying() || !doc.markdown) return;
    copying.set(true);
    try {
      await Clipboard.writeText(doc.markdown);
      if (mounted) {
        copiedVersion.set(doc.version);
        clearTimeout(copiedTimer);
        copiedTimer = setTimeout(() => {
          if (mounted) copiedVersion.set(null);
        }, 1800);
      }
    } catch (reason) {
      if (mounted) {
        toast.show({
          id: 'docx.copy',
          tone: 'danger',
          message: renderText(errorText(reason, 'Could not copy to the clipboard.')),
        });
      }
    } finally {
      if (mounted) copying.set(false);
    }
  }, null);

  const openDefault = props.openInDefaultApp
    ? inputAction(async () => {
        try {
          await props.openInDefaultApp?.();
        } catch (reason) {
          toast.show({
            id: 'docx.open-default',
            tone: 'danger',
            message: renderText(errorText(reason, 'Could not open this item.')),
          });
        }
      }, null)
    : undefined;

  const metaLine = () => {
    const doc = props.view();
    const parts: string[] = [];
    if (doc.author) parts.push(doc.author);
    parts.push(tr('{words} words', { words: formatCount(doc.wordCount) }));
    parts.push(tr('{paragraphs} paragraphs', { paragraphs: formatCount(doc.paragraphCount) }));
    if (doc.truncated) parts.push(tr('Truncated'));
    return parts.join(' · ');
  };

  const metaTooltip = () => {
    const doc = props.view();
    const parts: string[] = [];
    if (doc.title) parts.push(doc.title);
    parts.push(metaLine());
    return parts.join(' — ');
  };

  const showDocumentTitle = () => {
    const doc = props.view();
    return Boolean(doc.title && !hasMatchingLeadingHeading(doc.markdown, doc.title));
  };

  const theme = () => useResolvedTheme();
  const isTouch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
  const title = () => (showDocumentTitle() ? props.view().title! : '');
  const ask = createDocxAsk(props.ask, props.view, title);
  const hasContent = () => props.view().markdown.trim().length > 0;
  const isCopied = () => copiedVersion() === props.view().version;
  const readingStyle = () => docxReadingStyle(theme());
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });

  return (
    <View style={{ flex: 1, minHeight: 0, gap: 6 }}>
      <If when={Boolean(props.externalPathLabel)}>
        <View style={{ flexDirection: 'row', alignItems: 'center' }}>
          {props.externalPathLabel}
        </View>
      </If>
      {props.statusBanner}
      <View
        style={{
          flexDirection: 'row',
          flexWrap: 'wrap',
          justifyContent: 'flex-end',
          alignItems: 'center',
          gap: 6,
        }}
      >
        {ask.toolbar()}
        {props.askButton}
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4, flexShrink: 0 }}>
          <Button
            emphasis="quiet"
            accessibilityLabel={isCopied() ? tr('Copied') : tr('Copy document text')}
            tooltip={<Tooltip content={isCopied() ? tr('Copied') : tr('Copy document text')} />}
            disabled={!hasContent() || copying()}
            onPress={copyDocument}
            style={{
              ...resolveControlStyle(theme(), { touch: isTouch() }),
              minHeight: 28,
              paddingHorizontal: 7,
              alignItems: 'center',
              justifyContent: 'center',
            }}
            focusStyle={resolveControlFocusStyle(theme())}
          >
            <Icon
              name={isCopied() ? 'check' : 'copy'}
              size={14}
              color={
                resolveButtonRecipe(theme(), {
                  emphasis: 'quiet',
                  disabled: !hasContent() || copying(),
                }).iconColor
              }
            />
          </Button>
          <If when={Boolean(props.onRefresh)}>
            <Button
              emphasis="quiet"
              accessibilityLabel={tr('Refresh current file')}
              tooltip={<Tooltip content={tr('Refresh current file')} />}
              onPress={() => props.onRefresh?.()}
              style={{
                ...resolveControlStyle(theme(), { touch: isTouch() }),
                minHeight: 28,
                paddingHorizontal: 7,
                alignItems: 'center',
                justifyContent: 'center',
              }}
              focusStyle={resolveControlFocusStyle(theme())}
            >
              <Icon
                name="refresh"
                size={14}
                color={resolveButtonRecipe(theme(), { emphasis: 'quiet' }).iconColor}
              />
            </Button>
          </If>
          {props.revealButton}
          {props.openExternalButton}
        </View>
      </View>
      {ask.editor.viewChat()}

      <If when={props.view().truncated}>
        <InlineCallout
          tone="warning"
          message={tr('This Word document was truncated for preview.')}
          action={
            openDefault
              ? {
                  label: tr('Open in default app'),
                  onPress: openDefault,
                }
              : undefined
          }
        />
      </If>

      <If
        when={hasContent()}
        else={
          <View
            style={{
              flex: 1,
              minHeight: 0,
              padding: 16,
              alignItems: 'center',
              justifyContent: 'center',
              gap: 10,
            }}
          >
            <Icon name="file" size={20} color={theme().surfaces.panel.foregrounds.muted} />
            <Text
              style={{
                fontSize: FONT_SIZES.body,
                lineHeight: theme().terminal ? 16 : 24,
                color: theme().surfaces.panel.foregrounds.secondary,
                textAlign: 'center',
              }}
            >
              {tr('This Word document has no readable text.')}
            </Text>
          </View>
        }
      >
        <If when={!!ask.editor.error() && !props.ask.question.editing()}>
          <Text style={{ ...captionStyle(), color: theme().surfaces.panel.foregrounds.secondary }}>
            {ask.editor.error()}
          </Text>
        </If>
        <View style={{ flex: 1, minHeight: 0 }} onLayout={({ bounds }) => ask.resize(bounds)}>
          <Scroll
            accessibilityLabel={tr('Word document preview')}
            style={{ flex: 1, minHeight: 0 }}
            onScroll={({ offset }) => ask.scroll(offset.y)}
          >
            <Each of={[props.view()]} key={(doc) => doc}>
              {(doc) => (
                <View
                  ref={ask.bind}
                  selectable
                  focusable
                  onFocus={() => ask.focused.set(true)}
                  onBlur={() => ask.focused.set(false)}
                  onSelectionChange={(event) => ask.select(doc(), event)}
                  onTouchStartCapture={platform.os === 'web' ? ask.begin : undefined}
                  onPressDown={
                    platform.os === 'web' ? (event) => ask.press(event.modifiers.shift) : undefined
                  }
                  style={{ paddingHorizontal: 14, paddingVertical: 12, gap: 10 }}
                >
                  <If when={showDocumentTitle()}>
                    <TextView
                      document={{
                        blocks: [{ type: 'paragraph', content: [{ type: 'text', text: title() }] }],
                      }}
                      searchMatches={ask.marks()?.title ?? []}
                      classes={{ searchMatch: 'bg-amber-400/30 underline' }}
                      styles={{
                        paragraph: {
                          ...readingStyle(),
                          fontSize: FONT_SIZES.heading,
                          fontWeight: FONT_WEIGHTS.semibold,
                          color: theme().surfaces.panel.foregrounds.text,
                        },
                      }}
                    />
                  </If>
                  <TextView
                    markdown={doc().markdown}
                    contentStyle={{ rowGap: 10 }}
                    onVisibleBlocksChange={ask.visible}
                    onScrollIntent={ask.dock}
                    options={docxOptions}
                    searchMatches={ask.marks()?.body ?? []}
                    classes={{ searchMatch: 'bg-amber-400/30 underline' }}
                    labels={{ table: tr('Markdown table'), copied: tr('Copied') }}
                    contextMenu={textViewLinkContextMenu({ canOpen: true })}
                    onContextMenuSelect={(event) =>
                      handleTextViewLinkContextMenuSelect({
                        id: event.id,
                        url: event.url ?? undefined,
                      })
                    }
                    onLinkPress={(event) => {
                      if (!isSafeDocxLinkUrl(event.url)) return;
                      void openUrl(event.url).catch((reason) => {
                        toast.show({
                          id: 'docx.link',
                          tone: 'danger',
                          message: renderText(errorText(reason, 'Could not open the link.')),
                        });
                      });
                    }}
                    styles={(() => {
                      const t = theme();
                      const fg = t.surfaces.panel.foregrounds;
                      const read = readingStyle();
                      return {
                        root: { ...read, color: fg.text },
                        paragraph: read,
                        heading: {
                          ...read,
                          fontSize: FONT_SIZES.title,
                          fontWeight: FONT_WEIGHTS.semibold,
                          color: fg.text,
                        },
                        heading1: { fontSize: FONT_SIZES.heading },
                        heading2: { fontSize: FONT_SIZES.title },
                        heading3: { fontSize: FONT_SIZES.subtitle },
                        heading4: { fontSize: FONT_SIZES.body },
                        heading5: { fontSize: FONT_SIZES.body },
                        heading6: { fontSize: FONT_SIZES.body },
                        blockquote: { borderLeftColor: t.colors.line, color: fg.secondary },
                        link: { color: fg.accentText },
                        code: {
                          color: t.surfaces.inline.foregrounds.text,
                          backgroundColor: t.surfaces.inline.background,
                          borderRadius: t.terminal ? 0 : lookRadius(t.look, 4),
                        },
                        ...codeBlockStyles(fg.text, 12),
                        ...(t.terminal
                          ? {}
                          : {
                              tableGrid: {
                                borderWidth: t.geometry.lineWidth,
                                borderColor: t.colors.line,
                                borderRadius: lookRadius(t.look, 10),
                              },
                            }),
                        tableCell: {
                          ...read,
                          ...(t.terminal ? {} : tableRule(t, 1)),
                          color: fg.text,
                        },
                        tableHeaderCell: {
                          ...read,
                          ...(t.terminal ? {} : tableRule(t, 0)),
                          color: t.surfaces.inline.foregrounds.text,
                          fontWeight: FONT_WEIGHTS.semibold,
                        },
                        tableHead: {
                          backgroundColor: t.surfaces.inline.background,
                          ...(t.terminal
                            ? {}
                            : {
                                borderTopLeftRadius: lookRadius(t.look, 9),
                                borderTopRightRadius: lookRadius(t.look, 9),
                              }),
                        },
                        rule: { backgroundColor: t.colors.line },
                      };
                    })()}
                  />
                </View>
              )}
            </Each>
          </Scroll>
          {ask.floating()}
          {ask.editor.panel()}
        </View>
      </If>
      <Text
        tooltip={<Tooltip content={metaTooltip()} />}
        style={{
          ...captionStyle(),
          color: theme().surfaces.panel.foregrounds.muted,
          numberOfLines: 1,
          textOverflow: 'ellipsis',
          userSelect: 'none',
        }}
      >
        {metaLine()}
      </Text>
    </View>
  );
}
