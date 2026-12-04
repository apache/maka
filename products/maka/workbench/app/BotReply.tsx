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

import { cleanup, computed, platform, signal, Text, View } from 'nsh';
import { Button, ContextMenu, MenuItem, TextView } from 'nsh/base';
import { CodeBlockAction, codeBlockActions, codeBlockStyles } from './codeBlockLook';
import { MarkdownImageView } from './MarkdownImage';
import { MermaidView } from './MermaidView';
import { SpecView, markdownExtensions } from './SpecView';
import { ThemeCard } from './ThemeCard';
import { ShimmerText } from './Loading';
import { workerLabel, workerStatus, shownWorkers } from './botWorkerStatus';
import { botPartPrefix, type ActiveWorker } from './botTranscriptCore';
import type { BotTranscriptMessage } from './botTranscript';
import { tr } from './locale';
import { compactCopyInset, CompactReplyFooter, LocalMessageCopy } from './CompactReplyFooter';
import type { replyMetrics } from './replyDetails';
import { Icon } from './Icon';
export { BotWorking } from './BotWorking';
import { splitSpecMarkdown } from './spec/session.ts';
import type { BindTextViewToc } from './turnToc';
import { reportClipboardError, writeClipboardText } from './MessageCopy';
import { createMessageSelection } from './messageSelection';
import {
  C,
  captionTextStyle,
  chatBodyTextStyle,
  floatingStyle,
  menuRowHoverStyle,
  menuRowStyle,
  quietFocusStyle,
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
          return (
            <View
              class={props.metrics ? 'group' : undefined}
              style={{ width: '100%', gap: props.metrics ? 0 : 16 }}
            >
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
                        <SpecView
                          source={() => {
                            const current = seg();
                            return current.kind === 'spec' ? current.source : '';
                          }}
                          sessionId={props.sessionId}
                          openLink={props.openLink}
                        />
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
              <If when={props.metrics}>
                <View
                  class="opacity-0 group-hover:opacity-100 group-focus-within:opacity-100"
                  style={{ marginLeft: compactCopyInset }}
                >
                  <CompactReplyFooter
                    at={message().at}
                    metrics={() => props.metrics!(message().at)}
                    copy={<LocalMessageCopy text={() => message().text} />}
                  />
                </View>
              </If>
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

/** Shown at the end of the Bot's Chat for a conversation it created that is running or waits. */
export function BotWaiting(props: {
  workers: () => readonly ActiveWorker[];
  open?(id: string): void;
}) {
  const expanded = signal(false);
  const toggleLabel = () =>
    expanded()
      ? tr('Collapse tasks')
      : tr('Show {count} more tasks', { count: props.workers().length - 2 });
  return (
    <View style={{ width: '100%', paddingVertical: 8, gap: 8 }}>
      <Each of={shownWorkers(props.workers(), expanded())} key={(worker) => worker.id}>
        {(worker) => {
          const status = () => workerStatus(worker(), tr);
          const hasTitle = () => !!worker().title.trim() && worker().title.trim() !== status();
          const marker = () => {
            switch (worker().activity) {
              case 'completed':
                return { name: 'check', color: C.success } as const;
              case 'cancelled':
                return { name: 'stop', color: C.muted } as const;
              case 'blocked':
                return { name: 'lock', color: C.danger } as const;
              case 'failed':
                return { name: 'close', color: C.danger } as const;
              case 'retrying':
              case 'awaitingAccess':
              case 'waiting':
                return { name: 'pause', color: C.warning } as const;
              default:
                return { name: 'activity', color: C.accentText } as const;
            }
          };
          return (
            <Button
              disabled={!props.open}
              accessibilityLabel={workerLabel(worker(), tr)}
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 5,
                width: '100%',
                minWidth: 0,
                maxWidth: '100%',
              }}
              onPress={() => props.open?.(worker().id)}
            >
              <View
                style={{ top: platform.os === 'macos' && platform.idiom === 'desktop' ? 1 : 0 }}
              >
                <Icon name={marker().name} size={14} color={marker().color} />
              </View>
              <If when={hasTitle()}>
                <Text
                  style={[
                    { ...captionTextStyle, color: C.muted, minWidth: 0, flexShrink: 1 },
                    { numberOfLines: 1, textOverflow: 'ellipsis' },
                  ]}
                >
                  {worker().title.trim()}
                </Text>
                <Text style={{ ...captionTextStyle, color: C.muted }}>·</Text>
              </If>
              <View style={{ maxWidth: hasTitle() ? '63%' : '90%', minWidth: 0, flexShrink: 0 }}>
                <If
                  when={worker().activity === 'working'}
                  else={
                    <Text
                      style={[
                        { ...captionTextStyle, color: C.text, flexShrink: 1, minWidth: 0 },
                        { numberOfLines: 1, textOverflow: 'ellipsis' },
                      ]}
                    >
                      {status()}
                    </Text>
                  }
                >
                  <ShimmerText text={status()} style={captionTextStyle} />
                </If>
              </View>
            </Button>
          );
        }}
      </Each>
      <If when={props.workers().length > 2}>
        <Button
          accessibilityLabel={toggleLabel()}
          style={{ alignSelf: 'flex-start' }}
          hoverStyle={{ backgroundColor: stateLayer('hover') }}
          focusStyle={quietFocusStyle()}
          onPress={() => expanded.set(!expanded())}
        >
          <Text style={{ ...captionTextStyle, color: C.secondary }}>{toggleLabel()}</Text>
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
