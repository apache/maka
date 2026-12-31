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
import { appearance } from './appearance';
import type { BakaTranscriptMessage } from './bakaTranscript';
import {
  exportMermaidTheme,
  resolveExportImageTheme,
  type ResolvedExportImageTheme,
} from './exportImageTheme';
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
  exportMessageFromBakaMessage,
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
  dropdownMotionConfig,
  floatingSurfaceStyle,
  FONT_SIZES,
  resolveControlStyle,
  resolveDisabledStyle,
  resolveMenuRowStyle,
  resolveMenuSeparatorStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  Tooltip,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';

export type MessageExportFormat = 'markdown' | 'text' | 'copy_image' | 'save_image';

export type MessageExportOutcome = 'completed' | 'cancelled' | 'failed';

export interface MessageExportSelectMultiple {
  active?: () => boolean;
  available(): boolean;
  enter(): void;
}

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
  exportTheme: ResolvedExportImageTheme,
): Promise<{
  renderMermaidSvg?: (source: string) => string | null;
  renderMathSvg?: (tex: string, display: boolean) => string | null;
}> {
  const combined = messages.map((m) => m.markdown).join('\n');
  let renderMermaidSvg: ((source: string) => string | null) | undefined;
  if (/^[ \t>]*(`{3,}|~{3,})\s*mermaid\b/im.test(combined)) {
    try {
      const mod = await loadDiagramSvg();
      const theme = exportMermaidTheme(exportTheme);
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

export async function resolveHistoryRowExportMessage(
  host: Host,
  row: Row,
  options: {
    sessionId: string;
    ownerKey: string;
    through: number;
    conversationTitle?: string;
    current: () => boolean;
  },
): Promise<ExportMessage | null> {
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

  return exportMessageFromHistoryRow(row, {
    fullText,
    userLabel: tr('You'),
    assistantLabel: tr('Assistant'),
    conversationTitle: options.conversationTitle,
  });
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
  const resolved = await resolveHistoryRowExportMessage(host, row, options);
  return resolved ? [resolved] : null;
}

export function resolveBakaExportMessages(
  message: BakaTranscriptMessage,
  conversationTitle?: string,
): ExportMessage[] {
  return [
    exportMessageFromBakaMessage(message, {
      bakaLabel: 'Baka',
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
  options?: {
    selectMultiple?: MessageExportSelectMultiple;
  },
) {
  const host = useHost();
  const busy = signal(false);
  const menuOpen = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
    menuOpen.set(false);
  });

  const run = async (format: MessageExportFormat): Promise<MessageExportOutcome> => {
    if (!alive || busy()) return 'cancelled';
    busy.set(true);
    let outcome: MessageExportOutcome = 'cancelled';
    try {
      const messages = await resolveMessages(() => alive);
      if (!alive || !messages || !hasExportableMessages(messages)) return 'cancelled';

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
          if (!alive) return 'cancelled';
          if (res.saved) {
            outcome = 'completed';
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
            outcome = 'completed';
            toast.show({
              id: 'message.export',
              tone: 'info',
              message: isMarkdown ? tr('Exported Markdown file.') : tr('Exported text file.'),
            });
          } else {
            outcome = 'failed';
          }
        }
        return outcome;
      }

      const exportTheme = resolveExportImageTheme(
        appearance.exportImageTheme(),
        useResolvedTheme().dark,
      );
      const { renderMermaidSvg, renderMathSvg } = await prepareExportRenderers(
        messages,
        exportTheme,
      );
      if (!alive) return 'cancelled';

      const html = buildMessageExportHtml(messages, {
        theme: exportTheme,
        conversationTitle: title,
        messageCountLabel:
          messages.length > 1
            ? tr('messageExport.cardMessageCount', { count: messages.length })
            : undefined,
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
        if (!alive) return 'cancelled';
        if (format === 'copy_image') {
          if (res.browserUnavailable) {
            outcome = 'failed';
            toast.show({
              id: 'message.export',
              tone: 'info',
              message: tr('No supported browser found to render an image.'),
            });
          } else if (res.copied) {
            outcome = 'completed';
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
          outcome = 'completed';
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
          outcome = 'completed';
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
          outcome = 'completed';
          toast.show({
            id: 'message.export',
            tone: 'info',
            message: tr(
              'Saving as an image requires the desktop app — downloaded an HTML file instead.',
            ),
          });
        } else {
          outcome = 'failed';
        }
      } else {
        outcome = 'failed';
        toast.show({
          id: 'message.export',
          tone: 'info',
          message: tr('Copying as an image requires the desktop app.'),
        });
      }
      return outcome;
    } catch (reason) {
      outcome = 'failed';
      if (alive) {
        toast.show({
          id: 'message.export',
          tone: 'danger',
          message: renderText(errorText(reason, 'Could not export message.')),
        });
      }
      return outcome;
    } finally {
      if (alive) busy.set(false);
    }
  };

  return {
    busy,
    run,
    menuOpen,
    setMenuOpen: (open: boolean) => menuOpen.set(open),
    selectMultiple: options?.selectMultiple,
  };
}

export type MessageExporter = ReturnType<typeof createMessageExporter>;

function ExportMenuItems(props: {
  busy(): boolean;
  minWidth?: number;
  selectMultiple?: MessageExportSelectMultiple;
  onSelect(format: MessageExportFormat): void;
}) {
  const theme = () => useResolvedTheme();
  const minWidth = props.minWidth ?? 176;
  const itemStyle = () => ({ ...resolveMenuRowStyle(theme()), minWidth });
  const hoverStyle = () => ({ backgroundColor: theme().surfaces.floating.states.hover });
  const labelStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
    color: theme().surfaces.floating.foregrounds.text,
  });
  return (
    <>
      <MenuItem
        accessibilityLabel={tr('Export as Markdown')}
        disabled={props.busy()}
        onSelect={() => props.onSelect('markdown')}
        style={itemStyle()}
        hoverStyle={hoverStyle()}
        focusStyle={hoverStyle()}
        disabledStyle={resolveDisabledStyle(theme())}
      >
        <Text style={labelStyle()}>{tr('Export as Markdown')}</Text>
      </MenuItem>
      <MenuItem
        accessibilityLabel={tr('Export as plain text')}
        disabled={props.busy()}
        onSelect={() => props.onSelect('text')}
        style={itemStyle()}
        hoverStyle={hoverStyle()}
        focusStyle={hoverStyle()}
        disabledStyle={resolveDisabledStyle(theme())}
      >
        <Text style={labelStyle()}>{tr('Export as plain text')}</Text>
      </MenuItem>
      <MenuSeparator style={resolveMenuSeparatorStyle(theme())} />
      <MenuItem
        accessibilityLabel={tr('Copy as image')}
        disabled={props.busy()}
        onSelect={() => props.onSelect('copy_image')}
        style={itemStyle()}
        hoverStyle={hoverStyle()}
        focusStyle={hoverStyle()}
        disabledStyle={resolveDisabledStyle(theme())}
      >
        <Text style={labelStyle()}>{tr('Copy as image')}</Text>
      </MenuItem>
      <MenuItem
        accessibilityLabel={tr('Save as image')}
        disabled={props.busy()}
        onSelect={() => props.onSelect('save_image')}
        style={itemStyle()}
        hoverStyle={hoverStyle()}
        focusStyle={hoverStyle()}
        disabledStyle={resolveDisabledStyle(theme())}
      >
        <Text style={labelStyle()}>{tr('Save as image')}</Text>
      </MenuItem>
      <If when={Boolean(props.selectMultiple?.available())}>
        <MenuSeparator style={resolveMenuSeparatorStyle(theme())} />
        <MenuItem
          accessibilityLabel={tr('Select messages')}
          disabled={props.busy()}
          onSelect={() => props.selectMultiple?.enter()}
          style={itemStyle()}
          hoverStyle={hoverStyle()}
          focusStyle={hoverStyle()}
          disabledStyle={resolveDisabledStyle(theme())}
        >
          <Text style={labelStyle()}>{tr('Select messages')}</Text>
        </MenuItem>
      </If>
    </>
  );
}

export function MessageExportSubmenu(props: { exporter: MessageExporter; minWidth?: number }) {
  const theme = () => useResolvedTheme();
  const minWidth = props.minWidth ?? 160;
  const hoverStyle = () => ({ backgroundColor: theme().surfaces.floating.states.hover });
  const labelStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
    color: theme().surfaces.floating.foregrounds.text,
  });
  const floatingMutedFg = () => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    const hoverBg = resolveOpaqueLayer(t.surfaces.floating.states.hover, bg);
    return resolveReadableToneAcross(t.surfaces.floating.foregrounds.muted, [bg, hoverBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  return (
    <Submenu
      offset={4}
      disabled={props.exporter.busy()}
      trigger={
        <View
          accessibilityLabel={props.exporter.busy() ? tr('Exporting…') : tr('Export')}
          style={{
            ...resolveMenuRowStyle(theme()),
            minWidth,
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 12,
          }}
          hoverStyle={hoverStyle()}
          focusStyle={hoverStyle()}
          disabledStyle={resolveDisabledStyle(theme())}
        >
          <Text style={labelStyle()}>
            {props.exporter.busy() ? tr('Exporting…') : tr('Export')}
          </Text>
          <Icon name="right" size={14} color={floatingMutedFg()} />
        </View>
      }
      back={
        <View
          accessibilityLabel={tr('Back')}
          style={{
            ...resolveMenuRowStyle(theme()),
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
          }}
          hoverStyle={hoverStyle()}
          focusStyle={hoverStyle()}
        >
          <Icon name="back" size={14} color={floatingMutedFg()} />
          <Text style={labelStyle()}>{tr('Back')}</Text>
        </View>
      }
    >
      <ExportMenuItems
        busy={props.exporter.busy}
        selectMultiple={props.exporter.selectMultiple}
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
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const label = () => (props.exporter.busy() ? tr('Exporting…') : tr('Export'));
  const compactIcon = () => Boolean(props.compact) && !theme().terminal && !shared.isTouchIdiom();
  const triggerIconFg = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const hoverBg = resolveOpaqueLayer(t.states.hover, bg);
    const pressBg = resolveOpaqueLayer(t.states.press, bg);
    return resolveReadableToneAcross(t.colors.muted, [bg, hoverBg, pressBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  cleanup(() => props.exporter.setMenuOpen(false));
  return (
    <Menu
      offset={4}
      margin={8}
      onOpenChange={({ open }) => props.exporter.setMenuOpen(open)}
      {...dropdownMotionConfig(theme())}
      popupStyle={floatingSurfaceStyle(theme())}
      trigger={
        <Button
          emphasis="quiet"
          pressScale="icon"
          accessibilityLabel={label()}
          tooltip={<Tooltip content={label()} />}
          disabled={props.disabled || props.exporter.busy()}
          style={{
            ...resolveControlStyle(theme(), { touch: shared.isTouchIdiom() }),
            width: compactIcon() ? 24 : 32,
            minHeight: compactIcon() ? 24 : 32,
            paddingVertical: compactIcon() ? 4 : 8,
            paddingHorizontal: compactIcon() ? 4 : 8,
            alignItems: 'center',
            justifyContent: 'center',
            flexShrink: 0,
          }}
        >
          <If
            when={props.exporter.busy()}
            else={<Icon name="download" size={compactIcon() ? 14 : 16} color={triggerIconFg()} />}
          >
            <LoadingIndicator size={14} color={triggerIconFg()} label={tr('Exporting…')} />
          </If>
        </Button>
      }
    >
      <ExportMenuItems
        busy={props.exporter.busy}
        selectMultiple={props.exporter.selectMultiple}
        onSelect={(format) => void props.exporter.run(format)}
      />
    </Menu>
  );
}
