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

import { cleanup, platform, signal, Text, View } from 'nsh';
import { Menu, MenuItem, MenuSeparator, Submenu, TextView } from 'nsh/base';
import type { AgentRoomMessage } from '../../../../packages/plugin-sdk/src/index.js';
import type { BotTranscriptMessage } from './botTranscript';
import type { Row } from './history';
import { useHost, type Host } from './host';
import { Icon } from './Icon';
import { LoadingIndicator } from './Loading';
import { tr } from './locale';
import { loadDiagramSvg } from './MermaidView';
import { readOriginal, type OriginalMessage } from './MessageCopy';
import {
  buildMessageExportHtml,
  buildSuggestedExportTitle,
  exportMessageFromBotMessage,
  exportMessageFromHistoryRow,
  exportMessageFromRoomMessage,
  formatMessagesAsMarkdown,
  formatMessagesAsPlainText,
  hasExportableMessages,
  sanitizeDownloadFilename,
  type ExportMessage,
} from './messageExport';
import { errorText, renderText } from './text';
import { toast } from './toastStore';
import {
  Button,
  C,
  captionTextStyle,
  controlDisabledStyle,
  controlStyle,
  floatingStyle,
  interactiveTransition,
  isDark,
  menuRowHoverStyle,
  menuRowStyle,
  menuSeparatorStyle,
  textTooltip,
} from './ui';

export type MessageExportFormat = 'markdown' | 'text' | 'copy_image' | 'save_image';

export function isMessageExportSupported(): boolean {
  return platform.idiom !== 'terminal';
}

function triggerWebDownload(filename: string, content: string, mimeType: string): boolean {
  const g = globalThis as unknown as {
    document?: {
      createElement: (tag: string) => { href: string; download: string; click: () => void };
    };
  };
  if (typeof Blob === 'undefined' || !g.document) return false;
  const blob = new Blob([content], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const a = g.document.createElement('a');
  a.href = url;
  a.download = filename;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
  return true;
}

async function prepareExportRenderers(
  messages: readonly ExportMessage[],
  dark: boolean,
): Promise<{
  renderMermaidSvg?: (source: string) => string | null;
  renderMathSvg?: (tex: string, display: boolean) => string | null;
}> {
  const combined = messages.map((m) => m.markdown).join('\n');
  let renderMermaidSvg: ((source: string) => string | null) | undefined;
  if (/^[ \t>]*(`{3,}|~{3,})\s*mermaid\b/im.test(combined)) {
    try {
      const mod = await loadDiagramSvg();
      const theme = dark
        ? {
            background: '#161920',
            text: '#eceef2',
            muted: '#8f96a6',
            secondary: '#8f96a6',
            surface: '#1b2029',
            raised: '#20242e',
            line: '#3b4354',
            accent: '#6ea8fe',
            danger: '#f87171',
          }
        : {
            background: '#ffffff',
            text: '#18181b',
            muted: '#6b7280',
            secondary: '#6b7280',
            surface: '#f8fafc',
            raised: '#ffffff',
            line: '#cbd5e1',
            accent: '#1d4ed8',
            danger: '#dc2626',
          };
      renderMermaidSvg = (source: string) => {
        try {
          return mod.diagramSvg(source, theme, 624).svg;
        } catch {
          return null;
        }
      };
    } catch {
      // Falls back to fenced code block when the diagram chunk is unavailable.
    }
  }

  if (
    typeof TextView.prepareMath === 'function' &&
    /\$\$|(?<!\\)\$(?!\$)[^\s$]|^[ \t>]*(`{3,}|~{3,})\s*(math|latex|tex)\b/im.test(combined)
  ) {
    await TextView.prepareMath();
  }
  const renderMathSvg =
    typeof TextView.renderMathSvg === 'function'
      ? (tex: string, display: boolean) =>
          TextView.renderMathSvg(tex, display, display ? 17 : 14) ?? null
      : undefined;

  return { renderMermaidSvg, renderMathSvg };
}

export async function resolveHistoryExportMessages(
  host: Host,
  row: Row,
  options: {
    sessionId: string;
    ownerKey: string;
    through: number;
    conversationTitle?: string;
    current: () => boolean;
  },
): Promise<ExportMessage[] | null> {
  const original: OriginalMessage | null =
    row.field === 'body' &&
    row.position &&
    (row.role === 'user' ||
      (row.role === 'assistant' && (row.finalOutput || row.position.kind !== 'live')))
      ? {
          sessionId: options.sessionId,
          key: options.ownerKey,
          role: row.role,
          position: { ...row.position },
          through: row.metadataThrough ?? options.through,
        }
      : null;

  let fullText = row.text;
  if (original !== null) {
    const read = await readOriginal(host, original, options.current);
    if (read === null) return null;
    fullText = read;
  }

  return [
    exportMessageFromHistoryRow(row, {
      fullText,
      userLabel: tr('You'),
      assistantLabel: tr('Assistant'),
      conversationTitle: options.conversationTitle,
    }),
  ];
}

export function resolveBotExportMessages(
  message: BotTranscriptMessage,
  conversationTitle?: string,
): ExportMessage[] {
  return [
    exportMessageFromBotMessage(message, {
      botLabel: 'Maka',
      conversationTitle,
    }),
  ];
}

export function resolveRoomExportMessages(
  message: AgentRoomMessage,
  options: {
    resolveSessionName: (sessionId: string) => string;
    roomTitle?: string;
  },
): ExportMessage[] {
  return [
    exportMessageFromRoomMessage(message, {
      resolveSessionName: options.resolveSessionName,
      humanLabel: tr('You'),
      roomTitle: options.roomTitle,
    }),
  ];
}

export function createMessageExporter(
  resolveMessages: (
    alive: () => boolean,
  ) => Promise<ExportMessage[] | null> | ExportMessage[] | null,
  conversationTitle?: () => string | undefined,
) {
  const host = useHost();
  const busy = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const run = async (format: MessageExportFormat) => {
    if (!alive || busy()) return;
    busy.set(true);
    try {
      const messages = await resolveMessages(() => alive);
      if (!alive || !messages || !hasExportableMessages(messages)) return;

      const title = conversationTitle?.();
      const suggestedTitle = buildSuggestedExportTitle(messages, title);
      const downloadStem = sanitizeDownloadFilename(suggestedTitle);

      if (format === 'markdown' || format === 'text') {
        const isMarkdown = format === 'markdown';
        const content = isMarkdown
          ? formatMessagesAsMarkdown(messages, {
              conversationTitle: title,
              attachmentsHeading: tr('Attachments'),
            })
          : formatMessagesAsPlainText(messages, {
              conversationTitle: title,
              attachmentsHeading: tr('Attachments'),
            });

        if (host.exportMessageText) {
          const res = await host.exportMessageText(
            isMarkdown ? 'md' : 'txt',
            suggestedTitle,
            content,
          );
          if (!alive) return;
          if (res.saved) {
            toast.show({
              id: 'message.export',
              tone: 'info',
              message: isMarkdown
                ? tr('Exported Markdown to {path}', { path: res.path ?? '' })
                : tr('Exported text to {path}', { path: res.path ?? '' }),
            });
          }
        } else {
          const ext = isMarkdown ? 'md' : 'txt';
          const mime = isMarkdown ? 'text/markdown;charset=utf-8' : 'text/plain;charset=utf-8';
          if (triggerWebDownload(`${downloadStem}.${ext}`, content, mime)) {
            toast.show({
              id: 'message.export',
              tone: 'info',
              message: isMarkdown ? tr('Exported Markdown file.') : tr('Exported text file.'),
            });
          }
        }
        return;
      }

      const dark = isDark();
      const { renderMermaidSvg, renderMathSvg } = await prepareExportRenderers(messages, dark);
      if (!alive) return;

      const html = buildMessageExportHtml(messages, {
        theme: dark ? 'dark' : 'light',
        conversationTitle: title,
        renderMermaidSvg,
        renderMathSvg,
      });

      if (host.exportMessageImage) {
        if (format === 'copy_image') {
          toast.show({
            id: 'message.export',
            tone: 'info',
            message: tr('Rendering image…'),
          });
        }
        const res = await host.exportMessageImage(
          format === 'copy_image' ? 'copy' : 'save',
          suggestedTitle,
          html,
        );
        if (!alive) return;
        if (format === 'copy_image') {
          if (res.browserUnavailable) {
            toast.show({
              id: 'message.export',
              tone: 'info',
              message: tr('No supported browser found to render an image.'),
            });
          } else if (res.copied) {
            toast.show({
              id: 'message.export',
              tone: res.truncated ? 'warning' : 'info',
              message: res.truncated
                ? tr(
                    'Copied image, but content was truncated because the message is too long. Export as Markdown for the full content.',
                  )
                : tr('Copied message as image.'),
            });
          }
        } else if (res.saved) {
          toast.show({
            id: 'message.export',
            tone: res.truncated ? 'warning' : 'info',
            message: res.truncated
              ? tr(
                  'Saved image to {path}, but content was truncated because the message is too long. Export as Markdown for the full content.',
                  { path: res.path ?? '' },
                )
              : tr('Saved image to {path}', { path: res.path ?? '' }),
          });
        } else if (res.openedFallback) {
          toast.show({
            id: 'message.export',
            tone: 'info',
            message: tr(
              'No supported browser found to save an image — opened the HTML version in your browser.',
            ),
          });
        }
      } else if (format === 'save_image') {
        if (triggerWebDownload(`${downloadStem}.html`, html, 'text/html;charset=utf-8')) {
          toast.show({
            id: 'message.export',
            tone: 'info',
            message: tr(
              'Saving as an image requires the desktop app — downloaded an HTML file instead.',
            ),
          });
        }
      } else {
        toast.show({
          id: 'message.export',
          tone: 'info',
          message: tr('Copying as an image requires the desktop app.'),
        });
      }
    } catch (reason) {
      if (alive) {
        toast.show({
          id: 'message.export',
          tone: 'danger',
          message: renderText(errorText(reason, 'Could not export message.')),
        });
      }
    } finally {
      if (alive) busy.set(false);
    }
  };

  return { busy, run };
}

export type MessageExporter = ReturnType<typeof createMessageExporter>;

function ExportMenuItems(props: {
  busy(): boolean;
  minWidth?: number;
  onSelect(format: MessageExportFormat): void;
}) {
  const minWidth = props.minWidth ?? 176;
  const itemStyle = { ...menuRowStyle(), minWidth };
  return (
    <>
      <MenuItem
        accessibilityLabel={tr('Export as Markdown')}
        disabled={props.busy()}
        onSelect={() => props.onSelect('markdown')}
        style={itemStyle}
        hoverStyle={menuRowHoverStyle()}
        focusStyle={menuRowHoverStyle()}
        disabledStyle={controlDisabledStyle}
      >
        <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Export as Markdown')}</Text>
      </MenuItem>
      <MenuItem
        accessibilityLabel={tr('Export as plain text')}
        disabled={props.busy()}
        onSelect={() => props.onSelect('text')}
        style={itemStyle}
        hoverStyle={menuRowHoverStyle()}
        focusStyle={menuRowHoverStyle()}
        disabledStyle={controlDisabledStyle}
      >
        <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Export as plain text')}</Text>
      </MenuItem>
      <MenuSeparator style={menuSeparatorStyle()} />
      <MenuItem
        accessibilityLabel={tr('Copy as image')}
        disabled={props.busy()}
        onSelect={() => props.onSelect('copy_image')}
        style={itemStyle}
        hoverStyle={menuRowHoverStyle()}
        focusStyle={menuRowHoverStyle()}
        disabledStyle={controlDisabledStyle}
      >
        <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Copy as image')}</Text>
      </MenuItem>
      <MenuItem
        accessibilityLabel={tr('Save as image')}
        disabled={props.busy()}
        onSelect={() => props.onSelect('save_image')}
        style={itemStyle}
        hoverStyle={menuRowHoverStyle()}
        focusStyle={menuRowHoverStyle()}
        disabledStyle={controlDisabledStyle}
      >
        <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Save as image')}</Text>
      </MenuItem>
    </>
  );
}

export function MessageExportSubmenu(props: { exporter: MessageExporter; minWidth?: number }) {
  const minWidth = props.minWidth ?? 160;
  return (
    <Submenu
      offset={4}
      disabled={props.exporter.busy()}
      trigger={
        <View
          accessibilityLabel={props.exporter.busy() ? tr('Exporting…') : tr('Export')}
          style={{
            ...menuRowStyle(),
            minWidth,
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 12,
          }}
          hoverStyle={menuRowHoverStyle()}
          focusStyle={menuRowHoverStyle()}
          disabledStyle={controlDisabledStyle}
        >
          <Text style={{ ...captionTextStyle, color: C.text }}>
            {props.exporter.busy() ? tr('Exporting…') : tr('Export')}
          </Text>
          <Icon name="right" size={14} color={C.muted} />
        </View>
      }
      back={
        <View
          accessibilityLabel={tr('Back')}
          style={{
            ...menuRowStyle(),
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
          }}
          hoverStyle={menuRowHoverStyle()}
          focusStyle={menuRowHoverStyle()}
        >
          <Icon name="back" size={14} color={C.muted} />
          <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Back')}</Text>
        </View>
      }
    >
      <ExportMenuItems
        busy={props.exporter.busy}
        onSelect={(format) => void props.exporter.run(format)}
      />
    </Submenu>
  );
}

export function MessageExportButton(props: {
  exporter: MessageExporter;
  compact?: boolean;
  disabled?: boolean;
}) {
  const label = () => (props.exporter.busy() ? tr('Exporting…') : tr('Export'));
  return (
    <Menu
      offset={4}
      margin={8}
      popupStyle={floatingStyle()}
      trigger={
        <Button
          accessibilityLabel={label()}
          tooltip={textTooltip(label)}
          disabled={props.disabled || props.exporter.busy()}
          style={{
            ...controlStyle(),
            ...interactiveTransition(),
            width: props.compact ? 24 : 32,
            minHeight: props.compact ? 24 : 32,
            paddingVertical: props.compact ? 4 : 8,
            paddingHorizontal: props.compact ? 4 : 8,
            alignItems: 'center',
            justifyContent: 'center',
            flexShrink: 0,
          }}
        >
          <If when={props.exporter.busy()} else={<Icon name="download" color={C.muted} />}>
            <LoadingIndicator size={14} color={C.muted} label={tr('Exporting…')} />
          </If>
        </Button>
      }
    >
      <ExportMenuItems
        busy={props.exporter.busy}
        onSelect={(format) => void props.exporter.run(format)}
      />
    </Menu>
  );
}
