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

import type { JSX } from 'nsh';
import { cleanup, computed, effect, platform, signal, Text, untracked, View } from 'nsh';
import type { TextViewHeadingsEvent, TextViewRef, TextViewVisibleBlocksEvent } from 'nsh/base';
import { SourceChip } from './AnswerSources';
import { citationOffsets, type InlineCitation, type AnswerSource } from './answerCitations';
import {
  EMPTY_FIND_RANGES,
  type BindSearchHighlight,
  type FindTextRange,
} from './conversationFindCore';
import { hasTextPrefix, messageBytes, type Row } from './history';
import { CodeBlockAction, codeBlockActions, codeBlockStyles } from './codeBlockLook';
import { MermaidView } from './MermaidView';
import { MarkdownImageView } from './MarkdownImage';
import { markdownImageId } from './bodyImageGalleryCore';
import { SpecView, markdownExtensions } from './SpecView';
import { RoomInviteCard, withRoomInvitations } from './RoomInviteCard';
import { ThemeCard } from './ThemeCard';
import { SourceText } from './SourceText';
import { MessageTextView } from './LinkContextMenu';
import { tr } from './locale';
import type { MessageSelection } from './messageSelection';
import type { SideMark } from './sideQuestions';
import { splitSpecMarkdown, type SpecRetryControl } from './spec/session.ts';
import { CHAT_STREAM_PRESET, THINKING_STREAM_PRESET } from './streamPacing';
import type { BindTextViewToc } from './turnToc';
import { appearance } from './appearance';
import {
  FONT_SIZES,
  sideMarkPalette,
  darkBackground,
  FONT_WEIGHTS,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadingTextStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';

type SideMarkPartStyles = {
  mark: {
    backgroundColor?: string;
    borderRadius?: number;
    textDecorationStyle?: 'dashed';
    textDecorationColor: string;
    textDecorationThickness?: number;
  };
  activeMark: {
    color: string;
    backgroundColor?: string;
    borderRadius?: number;
    textDecorationStyle?: 'solid';
    textDecorationColor: string;
    textDecorationThickness?: number;
  };
};

let sideMarkStylesCache: { key: string; value: SideMarkPartStyles } | null = null;
function resolveSideMarkStyles(theme: ResolvedTheme): SideMarkPartStyles {
  const background = theme.colors.background;
  const foreground = theme.colors.text;
  const primary = theme.colors.accent;
  const markRadius = theme.terminal ? 0 : resolveThemeNominalRadius(theme, 3);
  const key = [
    theme.terminal ? 1 : 0,
    background,
    foreground,
    primary,
    theme.highContrast ? 1 : 0,
    markRadius,
  ].join('|');
  if (sideMarkStylesCache?.key === key) return sideMarkStylesCache.value;
  const palette = sideMarkPalette({ background, foreground, primary }, theme.look);
  const value: SideMarkPartStyles = theme.terminal
    ? {
        mark: { textDecorationColor: palette.activeUnderline },
        activeMark: {
          color: palette.activeUnderline,
          textDecorationColor: palette.activeUnderline,
        },
      }
    : {
        mark: {
          backgroundColor: palette.tint,
          borderRadius: markRadius,
          textDecorationStyle: 'dashed' as const,
          textDecorationColor: palette.underline,
          textDecorationThickness: 1.5,
        },
        activeMark: {
          color: foreground,
          backgroundColor: palette.activeTint,
          borderRadius: markRadius,
          textDecorationStyle: 'solid' as const,
          textDecorationColor: palette.activeUnderline,
          textDecorationThickness: 2,
        },
      };
  sideMarkStylesCache = { key, value };
  return value;
}

/** Shared block gap for chat Markdown replies (regular conversations and Baka). */
export const chatMarkdownBlockGap = (compact = false) => (compact ? 6 : 10);

/**
 * Shared desktop & terminal Markdown stylesheet for chat replies.
 * Layers padded translucent inline code pills, crisp list markers & rhythm,
 * and compact tables on top of the look's heading/leading/tracking settings.
 */
export function chatMarkdownStyles(options: {
  reading: { fontSize: number; lineHeight: number; letterSpacing?: number };
  color: string;
  compact?: boolean;
}) {
  const { reading, color, compact = false } = options;
  const theme = useResolvedTheme();
  const terminal = theme.terminal;
  const r = (nominal: number) => (terminal ? 0 : resolveThemeNominalRadius(theme, nominal));
  const linkColor = resolveReadableToneAcross(
    theme.colors.accentText,
    [theme.surfaces.panel.background, theme.surfaces.group.background],
    { dark: theme.dark, highContrast: theme.highContrast },
  );
  const codeColor = terminal
    ? resolveReadableToneAcross(color, [theme.surfaces.group.background], {
        dark: darkBackground(theme.surfaces.group.background),
        highContrast: theme.highContrast,
      })
    : resolveReadableToneAcross(
        color,
        [
          theme.surfaces.panel.background,
          theme.surfaces.sheet.background,
          theme.surfaces.group.background,
        ].map((bg) => resolveOpaqueLayer(theme.states.hover, bg)),
        { dark: theme.dark, highContrast: theme.highContrast },
      );
  const headingStyle = (
    fontSize: number,
    standardLineHeight: number,
    compactLineHeight: number,
    tracking: number,
    paddingBottom: number,
  ) => {
    if (terminal) {
      return { fontSize: compact ? FONT_SIZES.secondary : fontSize, lineHeight: 16 };
    }
    if (compact) {
      return {
        fontSize: FONT_SIZES.secondary,
        lineHeight: 19,
        letterSpacing: -0.08,
      };
    }
    const compactLeading = appearance.chatLineSpacing() === 'compact';
    return {
      fontSize,
      lineHeight: compactLeading ? compactLineHeight : standardLineHeight,
      letterSpacing: Math.max(-0.5, theme.typography.letterSpacing + tracking),
      paddingBottom,
    };
  };
  const tableText = compact
    ? { fontSize: FONT_SIZES.small, lineHeight: 18 }
    : { fontSize: FONT_SIZES.secondary, lineHeight: 20 };
  const desktopReply =
    (platform.idiom === 'desktop' || platform.idiom === 'mac') && platform.os !== 'web' && !compact;
  const proseStyles = desktopReply
    ? {
        paragraph: reading,
        headingAfterRule: { marginTop: 0 },
        footnotes: {
          fontSize: FONT_SIZES.secondary,
          lineHeight: 20,
          color: theme.colors.muted,
          marginTop: 4,
          gap: 3,
        },
        footnoteLabel: { fontSize: FONT_SIZES.secondary, lineHeight: 20 },
        rule: { marginVertical: 6, borderColor: theme.colors.line },
      }
    : {
        paragraph: reading,
        rule: { backgroundColor: theme.colors.lineSoft },
      };

  return {
    root: { ...reading, color },
    ...proseStyles,
    heading: {
      ...(desktopReply
        ? headingStyle(FONT_SIZES.section, 26, 24, -0.25, 0)
        : headingStyle(FONT_SIZES.title, 24, 22, -0.2, 2)),
      fontWeight: FONT_WEIGHTS.semibold,
      color,
    },
    heading1: headingStyle(FONT_SIZES.heading, 28, 26, -0.35, 2),
    heading2: desktopReply
      ? headingStyle(FONT_SIZES.section, 26, 24, -0.25, 0)
      : headingStyle(FONT_SIZES.title, 24, 22, -0.2, 2),
    heading3: desktopReply
      ? headingStyle(FONT_SIZES.title, 23, 21, -0.18, 1)
      : headingStyle(FONT_SIZES.subtitle, 23, 21, -0.15, 2),
    heading4: desktopReply
      ? headingStyle(FONT_SIZES.body, 21, 19, -0.1, 1)
      : headingStyle(FONT_SIZES.body, 22, 20, -0.1, 1),
    heading5: desktopReply
      ? headingStyle(FONT_SIZES.body, 21, 19, -0.1, 1)
      : headingStyle(FONT_SIZES.body, 22, 20, -0.1, 1),
    heading6: desktopReply
      ? headingStyle(FONT_SIZES.body, 21, 19, -0.1, 1)
      : headingStyle(FONT_SIZES.body, 22, 20, -0.1, 1),
    ...(terminal
      ? {}
      : {
          list: { gap: compact ? 2 : 4, paddingLeft: compact ? 0 : 4 },
          listItemContent: { gap: compact ? 3 : 6 },
          listMarker: { color: theme.colors.secondary },
        }),
    blockquote: { borderLeftColor: theme.colors.line, color: theme.colors.secondary },
    link: { color: linkColor, textDecorationColor: linkColor },
    ...resolveSideMarkStyles(theme),
    code: {
      color: codeColor,
      ...(terminal
        ? { backgroundColor: theme.surfaces.group.background }
        : {
            fontSize: compact
              ? FONT_SIZES.small
              : Math.max(FONT_SIZES.small, Math.round(reading.fontSize * 0.875)),
            backgroundColor: theme.states.hover,
            borderRadius: r(5),
            paddingHorizontal: compact ? 4 : 5,
            paddingVertical: compact ? 1 : 1.5,
          }),
    },
    ...codeBlockStyles(color, compact ? 8 : 10),
    ...(terminal
      ? {}
      : {
          tableGrid: {
            borderWidth: theme.geometry.lineWidth,
            borderColor: theme.colors.lineSoft,
            borderRadius: compact ? r(8) : r(10),
          },
        }),
    tableCell: {
      ...(terminal ? reading : tableText),
      ...(terminal ? {} : tableRule(theme, 1, compact)),
      color,
    },
    tableHeaderCell: {
      ...(terminal ? reading : tableText),
      ...(terminal ? {} : tableRule(theme, 0, compact)),
      ...(terminal || compact ? {} : { paddingVertical: 7 }),
      color: terminal || !compact ? color : theme.colors.secondary,
      fontWeight: FONT_WEIGHTS.semibold,
    },
    tableHead: {
      backgroundColor: theme.surfaces.group.background,
      ...(terminal
        ? {}
        : {
            borderTopLeftRadius: compact ? r(7) : r(9),
            borderTopRightRadius: compact ? r(7) : r(9),
          }),
    },
  };
}

export function MarkdownBody(props: {
  row: () => Row;
  retrySpec?: SpecRetryControl;
  citations?(): readonly InlineCitation[] | undefined;
  bindToc?: BindTextViewToc;
  bindSearch?: BindSearchHighlight;
  sourceId: string;
  sessionId: string;
  compact?: boolean;
  /** Signed-in users can send Markdown code without instantiating a generated view. */
  interactiveBlocks?: boolean;
  /** False when the surrounding message owns text selection. */
  selectable?: boolean;
  /**
   * Wraps the selectable text in the message's own context menu. A secondary click on
   * selectable text reaches only a menu bound to the selectable view itself.
   */
  menu?(body: JSX.Element): JSX.Element;
  /** Reports live text selection to the owning message row. */
  selection?: MessageSelection;
  /** The side questions asked beside this reply, whose passages are underlined. */
  marks?(): readonly SideMark[];
  openSide?(sessionId: string): void;
  /** Reports which mark ids matched a prose passage in the rendered document. */
  onMarksMatch?(ids: ReadonlySet<string>): void;
  /** Compact size in the full text color, for a message another agent sent. */
  fullColor?: boolean;
  /** The complete text, read apart from the row, shown in place of the row's own. */
  text?(): string;
  /** True while the owning conversation is actively fetching older pages to fill a missing prefix. */
  fillingPrefix?(): boolean;
  /** Disable parent-viewport virtualization so the body sizes to its content inside shrink-to-fit bubbles. */
  virtualized?: boolean;
  galleryOwner?: string | (() => string | undefined);
  openLink(target: string, restoreFocus: () => boolean): Promise<void>;
  userScroll(): void;
}) {
  const failure = signal<string | null>(null);
  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const isStreaming = () => {
    if (props.text !== undefined) return false;
    const r = props.row();
    return r.closedAt === null || Boolean(r.preview);
  };

  const makeLinkGuard = () => {
    const row = props.row();
    const sourceId = props.sourceId;
    return () => {
      const current = props.row();
      return (
        alive &&
        props.sourceId === sourceId &&
        current.messageId === row.messageId &&
        current.field === row.field &&
        (props.text !== undefined || (hasTextPrefix(current) && current.text.startsWith(row.text)))
      );
    };
  };

  const openSpecLink = (target: string, restoreFocus: () => boolean): Promise<void> => {
    const owns = makeLinkGuard();
    if (!owns()) return Promise.resolve();
    return props.openLink(target, () => {
      if (!owns()) return false;
      return restoreFocus();
    });
  };

  const marks = () => props.marks?.() ?? [];
  const rawMarkdown = () => (props.text ? props.text() : props.row().text);
  const segmentMatches = new Map<string, readonly string[]>();
  const reportMatches = () => {
    const matched = new Set<string>();
    for (const ids of segmentMatches.values()) for (const id of ids) matched.add(id);
    props.onMarksMatch?.(matched);
  };
  const segments = computed<ReturnType<typeof withRoomInvitations>>(() => {
    const text = rawMarkdown();
    const parts =
      props.interactiveBlocks === false
        ? [{ kind: 'markdown' as const, key: 'markdown', text, start: 0 }]
        : splitSpecMarkdown(text);
    return text.includes('maka://room-invite/v1?') ? withRoomInvitations(parts) : parts;
  });
  const markers = computed(() => {
    const citations = props.citations?.();
    if (!citations?.length) return [];
    const row = props.row();
    if (props.text === undefined && !hasTextPrefix(row)) return [];
    return citationOffsets(rawMarkdown(), citations, row.totalBytes);
  });
  // Each TextView parses its own segment. Spec contents belong to SpecView,
  // so citations within that fence follow the generated view.
  const segmentMarkers = computed(() => {
    const result = new Map<string, { name: string; afterByte: number; source: AnswerSource }[]>();
    const positioned = markers();
    if (!positioned.length) return result;
    const text = rawMarkdown();
    let end = 0;
    let bytes = 0;
    let next = 0;
    for (const seg of segments()) {
      const start = seg.kind === 'markdown' ? seg.start : end;
      bytes += messageBytes(text.slice(end, start));
      end = seg.kind === 'markdown' ? start + seg.text.length : seg.end;
      const limit = bytes + messageBytes(text.slice(start, end));
      const here = [];
      while (next < positioned.length && positioned[next]!.byte <= limit) {
        const marker = positioned[next]!;
        here.push({
          name: `source-${here.length}`,
          afterByte: marker.byte - bytes,
          source: marker.source,
        });
        next++;
      }
      if (here.length) result.set(seg.key, here);
      bytes = limit;
    }
    return result;
  });
  const ownerIdentity = computed(() => {
    const r = props.row();
    return `${props.sourceId}\0${r.messageId}\0${r.field}`;
  });
  let lastOwnerIdentity = untracked(ownerIdentity);
  effect(() => {
    const nextOwner = ownerIdentity();
    if (nextOwner === lastOwnerIdentity) return;
    lastOwnerIdentity = nextOwner;
    untracked(() => {
      if (failure() !== null) failure.set(null);
      if (segmentMatches.size > 0) segmentMatches.clear();
    });
  });

  const theme = () => useResolvedTheme();
  // A look's letter spacing reaches a conversation's text, not its compact notes.
  const readingStyle = () =>
    props.compact
      ? { fontSize: FONT_SIZES.secondary, lineHeight: theme().terminal ? 16 : 20 }
      : resolveReadingTextStyle(theme(), { chatLineSpacing: appearance.chatLineSpacing() });
  const color = () =>
    props.compact && !props.fullColor ? theme().colors.muted : theme().colors.text;
  const blockGap = chatMarkdownBlockGap(props.compact);
  const plainSearch = computed(() => {
    const bound = props.bindSearch?.('plain');
    if (bound) cleanup(() => bound.dispose());
    return bound;
  });

  const deferPrefixlessSource = () => {
    if (props.text !== undefined || !props.fillingPrefix?.()) return false;
    const row = props.row();
    return (
      row.role === 'assistant' &&
      row.field === 'body' &&
      !row.tool &&
      !row.sourceCitation &&
      !hasTextPrefix(row)
    );
  };
  const prefixFallbackExpired = signal(false);
  effect(() => {
    if (!deferPrefixlessSource()) {
      prefixFallbackExpired.set(false);
      return;
    }
    const timer = setTimeout(() => {
      if (alive) prefixFallbackExpired.set(true);
    }, 300);
    cleanup(() => clearTimeout(timer));
  });

  const ownsSelection = props.selectable !== false;
  const body = (
    <View
      ref={ownsSelection ? (node) => props.selection?.bindArea('markdown', node) : undefined}
      selectable={ownsSelection}
      onSelectionChange={
        ownsSelection
          ? (event) =>
              props.selection?.set(event.text, 'markdown', {
                pageBounds: event.pageBounds,
                dragging: event.dragging,
              })
          : undefined
      }
    >
      <If
        when={props.text !== undefined || hasTextPrefix(props.row())}
        else={
          <If
            when={deferPrefixlessSource() && !prefixFallbackExpired()}
            else={
              <Text style={{ ...readingStyle(), color: color() }}>
                <SourceText
                  row={props.row}
                  sourceId={props.sourceId}
                  highlight={() => plainSearch()?.highlight() ?? null}
                />
              </Text>
            }
          >
            <View style={{ minHeight: 24, width: '100%' }} />
          </If>
        }
      >
        <View
          style={{
            ...(props.virtualized === false ? { minWidth: 0 } : { width: '100%' }),
            gap: blockGap,
          }}
        >
          <Each
            of={segments()}
            key={(seg) => (seg.kind === 'spec' ? `${ownerIdentity()}\0${seg.key}` : seg.key)}
          >
            {(seg) => {
              const segKey = seg().key;
              let streamingOwner = untracked(ownerIdentity);
              let sawStreaming = untracked(isStreaming);
              cleanup(() => {
                if (segmentMatches.delete(segKey)) reportMatches();
              });
              const atSegment = () => segmentMarkers().get(seg().key);
              const initialSeg = seg();
              if (initialSeg.kind === 'invitation') {
                return (
                  <RoomInviteCard
                    uri={(() => {
                      const s = seg();
                      return s.kind === 'invitation' ? s.uri : '';
                    })()}
                  />
                );
              }
              const textViewNode = signal<TextViewRef | null>(null);
              const currentBindToc = computed(() => props.bindToc);
              const currentBindSearch = computed(() => props.bindSearch);
              const segKind = computed(() => seg().kind);
              const segStart = computed(() => {
                const current = seg();
                return current.kind === 'markdown' ? current.start : -1;
              });
              let lastHeadingsEvent: TextViewHeadingsEvent | null = null;
              let lastVisibleBlocksEvent: TextViewVisibleBlocksEvent | null = null;
              const toc = computed(() => {
                if (segKind() !== 'markdown') return undefined;
                const bind = currentBindToc();
                if (!bind) return undefined;
                const bound = bind(segKey, segStart());
                cleanup(() => bound.dispose());
                return bound;
              });
              const searchPart = computed(() => {
                if (segKind() !== 'markdown') return undefined;
                const bind = currentBindSearch();
                if (!bind) return undefined;
                const bound = bind(segKey);
                cleanup(() => bound.dispose());
                return bound;
              });
              effect(() => {
                const bound = toc();
                const node = textViewNode();
                if (!bound || !node) return;
                untracked(() => {
                  bound.onRef(node);
                  // NSH TextView suppresses HeadingsChange when a recycled cell parses the
                  // exact same heading list for a new owner, so replay the last observed events.
                  if (lastHeadingsEvent !== null) {
                    bound.onHeadingsChange(lastHeadingsEvent);
                  }
                  if (lastVisibleBlocksEvent !== null) {
                    bound.onVisibleBlocksChange(lastVisibleBlocksEvent);
                  }
                });
              });
              effect(() => {
                const bound = searchPart();
                const node = textViewNode();
                if (!bound) return;
                untracked(() => {
                  bound.onRef(node);
                });
              });
              const extensions = () => {
                const base = props.interactiveBlocks === false ? [] : markdownExtensions;
                const inline = atSegment();
                return inline
                  ? [...base, ...inline.map(({ name, afterByte }) => ({ name, afterByte }))]
                  : base;
              };
              return (
                <If
                  when={seg().kind === 'spec'}
                  else={
                    <MessageTextView
                      ref={(node) => {
                        textViewNode.set(node);
                      }}
                      onHeadingsChange={(event) => {
                        lastHeadingsEvent = event;
                        toc()?.onHeadingsChange(event);
                      }}
                      onVisibleBlocksChange={
                        toc()
                          ? (event) => {
                              lastVisibleBlocksEvent = event;
                              toc()?.onVisibleBlocksChange(event);
                            }
                          : undefined
                      }
                      searchMatches={
                        (searchPart()?.ranges() ?? EMPTY_FIND_RANGES) as FindTextRange[]
                      }
                      searchMatchesVersion={searchPart()?.version() ?? null}
                      currentSearchMatch={searchPart()?.current() ?? null}
                      markdown={(() => {
                        const s = seg();
                        return s.kind === 'markdown' ? s.text : '';
                      })()}
                      extensions={extensions()}
                      marks={marks().map((mark) => ({
                        id: mark.id,
                        title: mark.title,
                        quotes: [...mark.quotes],
                        active: mark.open,
                      }))}
                      onMarkPress={({ id }) => props.openSide?.(id)}
                      onMarksMatch={({ ids }) => {
                        if (ids.length > 0) segmentMatches.set(segKey, ids);
                        else segmentMatches.delete(segKey);
                        reportMatches();
                      }}
                      renderCustom={(node) => {
                        const marker = node.name.startsWith('source-')
                          ? atSegment()?.[Number(node.name.slice(7))]
                          : undefined;
                        if (marker)
                          return (
                            <SourceChip source={() => marker.source} openLink={openSpecLink} />
                          );
                        if (node.name === 'maka-theme')
                          return <ThemeCard source={() => node.text ?? ''} />;
                        return node.name === 'spec' ? (
                          <SpecView
                            retrySpec={props.retrySpec}
                            source={() => node.text ?? ''}
                            streaming={isStreaming}
                            sessionId={props.sessionId}
                            openLink={openSpecLink}
                          />
                        ) : (
                          <MermaidView source={() => node.text ?? ''} />
                        );
                      }}
                      sourceId={(() => {
                        const s = seg();
                        return s.kind === 'markdown' && s.start === 0 ? props.sourceId : undefined;
                      })()}
                      virtualized={props.virtualized}
                      contentStyle={{ rowGap: blockGap }}
                      options={{
                        streaming: props.interactiveBlocks !== false && isStreaming(),
                        preserveLineBreaks: true,
                      }}
                      streamReveal={(() => {
                        if (props.text !== undefined || props.interactiveBlocks === false)
                          return undefined;
                        const currentOwner = ownerIdentity();
                        if (currentOwner !== streamingOwner) {
                          streamingOwner = currentOwner;
                          sawStreaming = false;
                        }
                        const active = isStreaming();
                        if (active) sawStreaming = true;
                        if (!sawStreaming) return undefined;
                        const r = props.row();
                        const thinking = r.field === 'thinking' || r.role === 'thinking';
                        return {
                          ...(thinking ? THINKING_STREAM_PRESET : CHAT_STREAM_PRESET),
                          active,
                        };
                      })()}
                      labels={{ table: tr('Markdown table'), copied: tr('Copied') }}
                      onScrollIntent={props.userScroll}
                      onParseError={({ reason }) => failure.set(reason)}
                      sessionId={props.sessionId}
                      streaming={isStreaming()}
                      selection={props.selection}
                      onLinkPress={(event) => {
                        const owns = makeLinkGuard();
                        const target = event.target;
                        if (owns() && (!target || target.isLive()))
                          void props.openLink(event.url, () => {
                            if (!owns() || !target) return false;
                            return target.focus();
                          });
                      }}
                      renderImage={(image, context) => {
                        const linked = context.link != null;
                        const imageIndex = typeof context.index === 'number' ? context.index : -1;
                        const galleryId =
                          !linked && imageIndex >= 0
                            ? () => {
                                const owner =
                                  typeof props.galleryOwner === 'function'
                                    ? props.galleryOwner()
                                    : props.galleryOwner;
                                return owner
                                  ? markdownImageId(owner, segKey, imageIndex, image.src)
                                  : undefined;
                              }
                            : undefined;
                        return (
                          <MarkdownImageView
                            image={() => image}
                            sessionId={props.sessionId}
                            linked={linked}
                            flow={context.flow}
                            lineHeight={context.lineHeight}
                            galleryId={galleryId}
                          />
                        );
                      }}
                      renderCodeBlockAction={(action) => <CodeBlockAction action={action} />}
                      codeBlockActions={codeBlockActions()}
                      styles={chatMarkdownStyles({
                        reading: readingStyle(),
                        color: color(),
                        compact: props.compact,
                      })}
                    />
                  }
                >
                  <View>
                    <SpecView
                      retrySpec={props.retrySpec}
                      card={() => {
                        const current = seg();
                        if (current.kind !== 'spec') return undefined;
                        return {
                          index: current.slot + 1,
                          count: segments().filter((item) => item.kind === 'spec').length,
                        };
                      }}
                      source={() => {
                        const current = seg();
                        return current.kind === 'spec' ? current.source : '';
                      }}
                      streaming={() => {
                        const current = seg();
                        return isStreaming() && current.kind === 'spec' && !current.closed;
                      }}
                      sessionId={props.sessionId}
                      openLink={openSpecLink}
                    />
                    <Each of={atSegment() ?? []} key={(marker) => marker.name}>
                      {(marker) => (
                        <SourceChip source={() => marker().source} openLink={openSpecLink} />
                      )}
                    </Each>
                  </View>
                </If>
              );
            }}
          </Each>
        </View>
        <If when={failure()}>
          <Text style={{ ...readingStyle(), color: color() }}>
            <SourceText row={props.row} sourceId={props.sourceId} />
          </Text>
        </If>
      </If>
    </View>
  );
  return props.menu ? props.menu(body) : body;
}

/** A desktop table cell's lines: a rule `top` wide above it, none beside or below. */
const tableRule = (theme: ResolvedTheme, top: number, compact = false) => ({
  paddingHorizontal: compact ? 10 : 12,
  paddingVertical: top === 0 ? (compact ? 6 : 8) : compact ? 6 : 7,
  borderTopWidth: top,
  borderRightWidth: 0,
  borderBottomWidth: 0,
  borderColor: theme.colors.lineSoft,
});
