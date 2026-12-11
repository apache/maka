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

import { cleanup, computed, platform, Text, View } from 'nsh';
import { ContextMenu, MenuItem, TextView } from 'nsh/base';
import { CodeBlockAction, codeBlockActions, codeBlockStyles } from './codeBlockLook';
import { MarkdownImageView } from './MarkdownImage';
import { MermaidView } from './MermaidView';
import { SpecView, markdownExtensions } from './SpecView';
import { ThemeCard } from './ThemeCard';
import { botPartPrefix } from './botTranscriptCore';
import type { BotTranscriptMessage } from './botTranscript';
import { handleTextViewLinkContextMenuSelect, textViewLinkContextMenu } from './LinkContextMenu';
import { tr } from './locale';
import { compactCopyInset, CompactReplyFooter, LocalMessageCopy } from './CompactReplyFooter';
import type { replyMetrics } from './replyDetails';
import { Icon } from './Icon';
export { BotWorking } from './BotWorking';
import { splitSpecMarkdown } from './spec/session.ts';
import type { BindTextViewToc } from './turnToc';
import { reportClipboardError, writeClipboardText } from './MessageCopy';
import {
  createMessageExporter,
  isMessageExportSupported,
  MessageExportButton,
  MessageExportSubmenu,
  resolveBotExportMessages,
} from './MessageExportMenu';
import { botSelectionId, isBotMessageExportable } from './messageExportSelectionCore';
import { MessageSelectCheckbox, type MessageMultiSelectHandle } from './MessageSelectionBar';
import { createMessageSelection } from './messageSelection';
import { isQuickQaSelectionAvailable } from './quickQaAvailability';
import { quickQaSelection } from './quickQaSelection';
import {
  Button,
  C,
  captionTextStyle,
  chatBodyTextStyle,
  floatingStyle,
  isTouchIdiom,
  menuRowHoverStyle,
  menuRowStyle,
  radius,
  stateLayer,
} from './ui';

/** Messages the Bot sent with `SendUser`, shown as its reply in the Chat view. */
export function BotReply(props: {
  messages: () => BotTranscriptMessage[];
  bindToc?: BindTextViewToc;
  sessionId?: string;
  imageSession?(target: string): string;
  metrics?(at: number): ReturnType<typeof replyMetrics>;
  openLink(target: string, restoreFocus: () => boolean): Promise<void>;
  userScroll(): void;
  quote?(message: BotTranscriptMessage, text: string): void;
  openInvestigation?(sessionId: string): void;
  /** The worker whose finished run this reply reports, when the Turn was started by one. */
  worker?: { title: () => string; exists: () => boolean; open(): void };
  conversationTitle?: () => string | undefined;
  multiSelect?: MessageMultiSelectHandle;
}) {
  const recordLabel = () => {
    const title = props.worker?.title().trim() ?? '';
    return title
      ? tr('View the record of {title}', { title })
      : tr('View the record of the worker');
  };
  return (
    <View
      style={{ width: '100%', paddingVertical: props.metrics ? 0 : 8, gap: props.metrics ? 0 : 16 }}
    >
      <Each of={props.messages()} key={(message) => String(message.sequence)}>
        {(message) => {
          const segments = computed(() => splitSpecMarkdown(message().text));
          const hasText = () => isBotMessageExportable(message());
          const canExport = () => isMessageExportSupported() && hasText();
          const showExportButton = () => canExport() && !props.multiSelect?.active();
          const selectionId = () => botSelectionId(message().sequence);
          const isSelecting = () => Boolean(props.multiSelect?.active() && canExport());
          const isSelected = () =>
            Boolean(isSelecting() && props.multiSelect?.isSelected(selectionId()));
          const exporter = createMessageExporter(
            () => resolveBotExportMessages(message(), props.conversationTitle?.()),
            props.conversationTitle,
            props.multiSelect
              ? {
                  selectMultiple: {
                    active: () => props.multiSelect!.active(),
                    available: () => isMessageExportSupported() && !props.multiSelect!.active(),
                    enter: () => props.multiSelect!.enter(selectionId()),
                  },
                }
              : undefined,
          );
          const itemBody = (
            <View class="group" style={{ width: '100%', gap: props.metrics ? 0 : 8 }}>
              <View style={{ gap: 16 }}>
                <If when={!!message().discovery}>
                  <Text style={{ ...captionTextStyle, color: C.muted }}>
                    {tr('Proactive discovery')}
                  </Text>
                </If>
                <Each of={segments()} key={(seg) => seg.key}>
                  {(seg) => {
                    const selection = createMessageSelection();
                    const copyText = (text: string) =>
                      void writeClipboardText(text).catch(reportClipboardError);
                    const copySelection = () => {
                      const passage = selection.current();
                      return passage ? () => copyText(passage) : null;
                    };
                    const askQuickQa = () => {
                      if (!isQuickQaSelectionAvailable()) return null;
                      const passage = selection.current();
                      if (!passage || !/\S/.test(passage)) return null;
                      return () => {
                        if (quickQaSelection.open(passage)) selection.clear();
                      };
                    };
                    const initialSeg = seg();
                    const toc =
                      initialSeg.kind === 'markdown'
                        ? props.bindToc?.(
                            `${botPartPrefix(message().sequence)}${initialSeg.key}`,
                            message().sequence * 1e9 + initialSeg.start,
                          )
                        : undefined;
                    if (toc) cleanup(() => toc.dispose());
                    return (
                      <If
                        when={seg().kind === 'spec'}
                        else={
                          <ContextMenu
                            offset={4}
                            margin={8}
                            popupStyle={floatingStyle()}
                            onOpenChange={({ open }) => selection.holdForMenu(open)}
                            trigger={
                              <View
                                ref={(node) => selection.bindArea('markdown', node)}
                                selectable
                                onSelectionChange={({ text }) => selection.set(text, 'markdown')}
                              >
                                <TextView
                                  ref={toc ? (node) => toc.onRef(node) : undefined}
                                  onHeadingsChange={
                                    toc ? (event) => toc.onHeadingsChange(event) : undefined
                                  }
                                  onVisibleBlocksChange={
                                    toc ? (event) => toc.onVisibleBlocksChange(event) : undefined
                                  }
                                  markdown={(() => {
                                    const s = seg();
                                    return s.kind === 'markdown' ? s.text : '';
                                  })()}
                                  extensions={markdownExtensions}
                                  renderCustom={(node) =>
                                    node.name === 'maka-theme' ? (
                                      <ThemeCard source={() => node.text ?? ''} />
                                    ) : node.name === 'spec' ? (
                                      <SpecView
                                        source={() => node.text ?? ''}
                                        sessionId={props.sessionId}
                                        openLink={props.openLink}
                                      />
                                    ) : (
                                      <MermaidView source={() => node.text ?? ''} />
                                    )
                                  }
                                  sourceId={(() => {
                                    const s = seg();
                                    return s.kind === 'markdown' && s.start === 0
                                      ? `bot/${message().sequence}`
                                      : undefined;
                                  })()}
                                  contentStyle={{ rowGap: 16 }}
                                  options={{ preserveLineBreaks: true }}
                                  labels={{ table: tr('Markdown table'), copied: tr('Copied') }}
                                  contextMenu={textViewLinkContextMenu({ selection })}
                                  onContextMenuSelect={(event) =>
                                    handleTextViewLinkContextMenuSelect(event, { selection })
                                  }
                                  onScrollIntent={props.userScroll}
                                  onLinkPress={(event) => {
                                    const target = event.target;
                                    if (!target || target.isLive()) {
                                      void props.openLink(event.url, () =>
                                        target ? target.focus() : false,
                                      );
                                    }
                                  }}
                                  renderImage={
                                    props.sessionId
                                      ? (image, context) => (
                                          <Each
                                            of={[
                                              props.imageSession?.(image.src) ?? props.sessionId!,
                                            ]}
                                            key={(id) => id}
                                          >
                                            {(id) => (
                                              <MarkdownImageView
                                                image={() => image}
                                                sessionId={id()}
                                                linked={context.link != null}
                                                flow={context.flow}
                                                lineHeight={context.lineHeight}
                                              />
                                            )}
                                          </Each>
                                        )
                                      : undefined
                                  }
                                  codeBlockActions={codeBlockActions()}
                                  renderCodeBlockAction={(action) => (
                                    <CodeBlockAction action={action} />
                                  )}
                                  styles={{
                                    ...codeBlockStyles(C.text, props.metrics ? 8 : 12),
                                    root: { ...chatBodyTextStyle(), color: C.text },
                                    paragraph: chatBodyTextStyle(),
                                    link: {
                                      color: C.accentText,
                                      textDecorationColor: C.accentText,
                                    },
                                    code: { color: C.accentHover, backgroundColor: C.card },
                                  }}
                                />
                              </View>
                            }
                          >
                            <If when={copySelection() !== null}>
                              <MenuItem
                                accessibilityLabel={tr('Copy selection')}
                                onSelect={() => copySelection()?.()}
                                style={{ ...menuRowStyle(), minWidth: 160 }}
                                hoverStyle={menuRowHoverStyle()}
                                focusStyle={menuRowHoverStyle()}
                              >
                                <Text style={{ ...captionTextStyle, color: C.text }}>
                                  {tr('Copy selection')}
                                </Text>
                              </MenuItem>
                            </If>
                            <If when={askQuickQa() !== null}>
                              <MenuItem
                                accessibilityLabel={tr('Quick Q&A')}
                                onSelect={() => askQuickQa()?.()}
                                style={{ ...menuRowStyle(), minWidth: 160 }}
                                hoverStyle={menuRowHoverStyle()}
                                focusStyle={menuRowHoverStyle()}
                              >
                                <Text style={{ ...captionTextStyle, color: C.text }}>
                                  {tr('Quick Q&A')}
                                </Text>
                              </MenuItem>
                            </If>
                            <MenuItem
                              accessibilityLabel={tr('Copy message')}
                              onSelect={() => copyText(message().text)}
                              style={{ ...menuRowStyle(), minWidth: 160 }}
                              hoverStyle={menuRowHoverStyle()}
                              focusStyle={menuRowHoverStyle()}
                            >
                              <Text style={{ ...captionTextStyle, color: C.text }}>
                                {tr('Copy message')}
                              </Text>
                            </MenuItem>
                            <If when={canExport()}>
                              <MessageExportSubmenu exporter={exporter} />
                            </If>
                            <If when={!!props.quote && !!selection.current()?.trim()}>
                              <MenuItem
                                accessibilityLabel={tr('Quote selection')}
                                onSelect={() => {
                                  const passage = selection.current();
                                  if (passage) props.quote?.(message(), passage);
                                }}
                                style={{ ...menuRowStyle(), minWidth: 160 }}
                                hoverStyle={menuRowHoverStyle()}
                                focusStyle={menuRowHoverStyle()}
                              >
                                <Text style={{ ...captionTextStyle, color: C.text }}>
                                  {tr('Quote selection')}
                                </Text>
                              </MenuItem>
                            </If>
                          </ContextMenu>
                        }
                      >
                        <ContextMenu
                          offset={4}
                          margin={8}
                          popupStyle={floatingStyle()}
                          trigger={
                            <View>
                              <SpecView
                                source={() => {
                                  const current = seg();
                                  return current.kind === 'spec' ? current.source : '';
                                }}
                                sessionId={props.sessionId}
                                openLink={props.openLink}
                              />
                            </View>
                          }
                        >
                          <MenuItem
                            accessibilityLabel={tr('Copy message')}
                            onSelect={() => copyText(message().text)}
                            style={{ ...menuRowStyle(), minWidth: 160 }}
                            hoverStyle={menuRowHoverStyle()}
                            focusStyle={menuRowHoverStyle()}
                          >
                            <Text style={{ ...captionTextStyle, color: C.text }}>
                              {tr('Copy message')}
                            </Text>
                          </MenuItem>
                          <If when={canExport()}>
                            <MessageExportSubmenu exporter={exporter} />
                          </If>
                        </ContextMenu>
                      </If>
                    );
                  }}
                </Each>
                <If when={!!message().discovery && !!props.openInvestigation}>
                  <Button
                    accessibilityLabel={tr('Open investigation')}
                    onPress={() => props.openInvestigation?.(message().discovery!.workerSessionId)}
                    style={{
                      flexDirection: 'row',
                      gap: 6,
                      alignSelf: 'flex-start',
                      alignItems: 'center',
                    }}
                  >
                    <Icon name="split" color={C.accentText} />
                    <Text style={{ ...captionTextStyle, color: C.accentText }}>
                      {tr('Open investigation')}
                    </Text>
                  </Button>
                </If>
              </View>
              <If
                when={props.metrics}
                else={
                  <If when={hasText()}>
                    <View
                      class={
                        platform.idiom === 'terminal' || isTouchIdiom()
                          ? undefined
                          : 'opacity-0 group-hover:opacity-100 group-focus-within:opacity-100'
                      }
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 4,
                        marginLeft: compactCopyInset,
                      }}
                    >
                      <LocalMessageCopy text={() => message().text} />
                      <If when={showExportButton()}>
                        <MessageExportButton compact exporter={exporter} />
                      </If>
                    </View>
                  </If>
                }
              >
                <View
                  class="opacity-0 group-hover:opacity-100 group-focus-within:opacity-100"
                  style={{ marginLeft: compactCopyInset }}
                >
                  <CompactReplyFooter
                    at={message().at}
                    metrics={() => props.metrics!(message().at)}
                    copy={<LocalMessageCopy text={() => message().text} />}
                    extra={
                      <If when={showExportButton()}>
                        <MessageExportButton compact exporter={exporter} />
                      </If>
                    }
                  />
                </View>
              </If>
            </View>
          );
          if (!props.multiSelect) return itemBody;
          return (
            <View
              style={{
                alignSelf: 'stretch',
                flexDirection: 'row',
                alignItems: 'flex-start',
                gap: isSelecting() ? 8 : 0,
                borderRadius: radius(12),
                backgroundColor: isSelected() ? C.accent + '12' : undefined,
                paddingHorizontal: isSelecting() ? 6 : 0,
                marginHorizontal: isSelecting() ? -6 : 0,
              }}
            >
              <If when={isSelecting()}>
                <MessageSelectCheckbox
                  selected={isSelected}
                  disabled={props.multiSelect!.busy()}
                  onToggle={() => props.multiSelect!.toggle(selectionId())}
                  style={{ marginTop: 2 }}
                />
              </If>
              <View style={{ flex: 1, minWidth: 0 }}>{itemBody}</View>
            </View>
          );
        }}
      </Each>
      <If when={props.worker?.exists() && !props.messages().some((message) => !!message.discovery)}>
        <Button
          accessibilityLabel={recordLabel()}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
            alignSelf: 'flex-start',
            maxWidth: '100%',
          }}
          onPress={() => props.worker?.open()}
        >
          <Icon name="split" color={C.accentText} />
          <Text
            style={[
              { ...captionTextStyle, color: C.accentText, flexShrink: 1 },
              { numberOfLines: 1 },
            ]}
          >
            {recordLabel()}
          </Text>
        </Button>
      </If>
    </View>
  );
}

/** Shown under a finished Turn that ended without a message and without going to sleep. */
export function BotNote(props: { text: () => string }) {
  return (
    <View style={{ paddingVertical: 8 }}>
      <Text style={{ ...captionTextStyle, color: C.muted }}>{props.text()}</Text>
    </View>
  );
}
