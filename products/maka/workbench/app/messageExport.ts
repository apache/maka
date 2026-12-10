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

import { escHtml, renderMarkdownToHtml } from '../../../../plugins/shared/markdownHtml.ts';

export type ExportMessageRole = 'user' | 'assistant' | 'bot' | 'system';

export interface ExportAttachment {
  name: string;
  mimeType?: string;
  bytes?: number;
  kind?: string;
}

export interface ExportMessage {
  id?: string;
  role: ExportMessageRole;
  author: string;
  timestamp?: number | null;
  markdown: string;
  attachments?: readonly ExportAttachment[];
  modelName?: string;
  conversationTitle?: string;
}

export interface MessageExportFormatOptions {
  conversationTitle?: string;
  locale?: string;
  timeZone?: string;
  attachmentsHeading?: string;
}

export interface MessageExportHtmlOptions extends MessageExportFormatOptions {
  theme?: 'light' | 'dark';
  footerBrand?: string;
  messageCountLabel?: string;
  renderMermaidSvg?: (source: string) => string | null;
  renderMathSvg?: (tex: string, display: boolean) => string | null;
}

export interface HistoryModelLike {
  kind: string;
  requestedModelId?: string | null;
  reportedModelId?: string | null;
  modelId?: string | null;
}

export interface HistoryRowLike {
  key?: string;
  messageId?: string;
  role: string;
  text: string;
  timestamp?: number;
  attachments?: readonly ExportAttachment[];
  model?: HistoryModelLike | null;
  replyInfo?: { modelId?: string | null } | null;
}

export interface BotMessageLike {
  sequence: number;
  messageId: string;
  text: string;
  at: number;
}

export interface RoomMessageLike {
  id: string;
  at: number;
  author:
    | { kind: 'human' }
    | { kind: 'session'; execution: { sessionId: string } }
    | { kind: string; [key: string]: unknown };
  content: {
    text: string;
    attachments?: readonly ExportAttachment[];
  };
}

export function exportMessageFromHistoryRow(
  row: HistoryRowLike,
  options: {
    fullText?: string;
    userLabel?: string;
    assistantLabel?: string;
    conversationTitle?: string;
  } = {},
): ExportMessage {
  const isUser = row.role === 'user';
  const role: ExportMessageRole = isUser
    ? 'user'
    : row.role === 'assistant'
      ? 'assistant'
      : 'system';
  const model = row.model;
  const resolvedModel =
    row.replyInfo?.modelId ??
    (model?.kind === 'native' ? (model.reportedModelId ?? model.requestedModelId) : model?.modelId);
  const modelName = (resolvedModel ?? '').trim() || undefined;
  const author = isUser
    ? options.userLabel?.trim() || 'User'
    : options.assistantLabel?.trim() || 'Assistant';
  return {
    id: row.messageId ?? row.key,
    role,
    author,
    timestamp: row.timestamp ?? null,
    markdown: options.fullText ?? row.text,
    attachments: row.attachments && row.attachments.length > 0 ? [...row.attachments] : undefined,
    modelName: isUser ? undefined : modelName,
    conversationTitle: options.conversationTitle?.trim() || undefined,
  };
}

export function exportMessageFromBotMessage(
  message: BotMessageLike,
  options: {
    botLabel?: string;
    modelName?: string;
    conversationTitle?: string;
  } = {},
): ExportMessage {
  return {
    id: message.messageId || `bot-${message.sequence}`,
    role: 'bot',
    author: options.botLabel?.trim() || 'Maka',
    timestamp: message.at,
    markdown: message.text,
    modelName: options.modelName?.trim() || undefined,
    conversationTitle: options.conversationTitle?.trim() || undefined,
  };
}

export function exportMessageFromRoomMessage(
  message: RoomMessageLike,
  options: {
    resolveSessionName?: (sessionId: string) => string;
    humanLabel?: string;
    roomTitle?: string;
  } = {},
): ExportMessage {
  const isHuman = message.author.kind === 'human';
  let author = options.humanLabel?.trim() || 'User';
  if (!isHuman) {
    const execution =
      'execution' in message.author &&
      message.author.execution &&
      typeof message.author.execution === 'object' &&
      'sessionId' in message.author.execution &&
      typeof message.author.execution.sessionId === 'string'
        ? message.author.execution.sessionId
        : null;
    author = (execution && options.resolveSessionName?.(execution)?.trim()) || 'Assistant';
  }
  return {
    id: message.id,
    role: isHuman ? 'user' : 'assistant',
    author,
    timestamp: message.at,
    markdown: message.content.text,
    attachments:
      message.content.attachments && message.content.attachments.length > 0
        ? [...message.content.attachments]
        : undefined,
    conversationTitle: options.roomTitle?.trim() || undefined,
  };
}

export function formatExportTimestamp(
  timestamp: number | null | undefined,
  options: { locale?: string; timeZone?: string } = {},
): string {
  if (typeof timestamp !== 'number' || !Number.isFinite(timestamp)) return '';
  const date = new Date(timestamp);
  if (Number.isNaN(date.getTime())) return '';
  try {
    return new Intl.DateTimeFormat(options.locale || undefined, {
      year: 'numeric',
      month: '2-digit',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit',
      hour12: false,
      ...(options.timeZone ? { timeZone: options.timeZone } : {}),
    }).format(date);
  } catch {
    const pad = (n: number) => String(n).padStart(2, '0');
    return `${date.getUTCFullYear()}-${pad(date.getUTCMonth() + 1)}-${pad(date.getUTCDate())} ${pad(date.getUTCHours())}:${pad(date.getUTCMinutes())}`;
  }
}

export function formatAttachmentBytes(bytes: number | undefined): string {
  if (typeof bytes !== 'number' || !Number.isFinite(bytes) || bytes < 0) return '';
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1).replace(/\.0$/, '')} KB`;
  if (bytes < 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(1).replace(/\.0$/, '')} MB`;
  }
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1).replace(/\.0$/, '')} GB`;
}

function formatAttachmentLine(att: ExportAttachment): string {
  const details = [att.mimeType, formatAttachmentBytes(att.bytes)].filter(Boolean).join(', ');
  return details ? `${att.name} (${details})` : att.name;
}

function resolveConversationTitle(messages: readonly ExportMessage[], override?: string): string {
  const explicit = override?.trim();
  if (explicit) return explicit;
  for (const msg of messages) {
    const candidate = msg.conversationTitle?.trim();
    if (candidate) return candidate;
  }
  return '';
}

export function hasExportableMessageContent(
  message: Pick<ExportMessage, 'markdown' | 'attachments'>,
): boolean {
  return message.markdown.trim().length > 0 || (message.attachments?.length ?? 0) > 0;
}

export function hasExportableMessages(
  messages: readonly Pick<ExportMessage, 'markdown' | 'attachments'>[],
): boolean {
  return messages.some(hasExportableMessageContent);
}

export function sanitizeDownloadFilename(raw: string, fallback = 'maka-message'): string {
  const cleaned = raw
    .trim()
    .replace(/[\\/:*?"<>|\u0000-\u001f\u007f]/g, '-')
    .replace(/\s+/g, ' ')
    .trim()
    .replace(/^\.+|\.+$/g, '')
    .slice(0, 80)
    .trim()
    .replace(/^\.+|\.+$/g, '');
  if (!cleaned || /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\..*)?$/i.test(cleaned)) {
    return fallback;
  }
  return cleaned;
}

const ESCAPABLE_MARKDOWN_CHAR = /^[\\`*_{}\[\]()#+\-.!|>~]$/;

function stripInlineMarkdown(raw: string): string {
  let open = '\uE000';
  let close = '\uE001';
  while (raw.includes(open) || raw.includes(close)) {
    open += '\uE000';
    close += '\uE001';
  }
  const stashed: string[] = [];
  const stash = (value: string): string => {
    const idx = stashed.length;
    stashed.push(value);
    return `${open}${idx}${close}`;
  };

  let text = '';
  let i = 0;
  while (i < raw.length) {
    const ch = raw[i]!;
    if (ch === '\\' && i + 1 < raw.length && ESCAPABLE_MARKDOWN_CHAR.test(raw[i + 1]!)) {
      text += stash(raw[i + 1]!);
      i += 2;
      continue;
    }
    if (ch === '`') {
      let tickLen = 1;
      while (i + tickLen < raw.length && raw[i + tickLen] === '`') {
        tickLen += 1;
      }
      let search = i + tickLen;
      let closeIdx = -1;
      while (search < raw.length) {
        const nextTick = raw.indexOf('`', search);
        if (nextTick === -1) break;
        let runLen = 1;
        while (nextTick + runLen < raw.length && raw[nextTick + runLen] === '`') {
          runLen += 1;
        }
        if (runLen === tickLen) {
          closeIdx = nextTick;
          break;
        }
        search = nextTick + runLen;
      }
      if (closeIdx !== -1) {
        let code = raw.slice(i + tickLen, closeIdx);
        if (code.length >= 2 && code.startsWith(' ') && code.endsWith(' ') && /[^ ]/.test(code)) {
          code = code.slice(1, -1);
        }
        text += stash(code);
        i = closeIdx + tickLen;
        continue;
      }
      text += raw.slice(i, i + tickLen);
      i += tickLen;
      continue;
    }
    text += ch;
    i += 1;
  }

  text = text.replace(/!\[([^\]]*)\]\(([^)]+)\)/g, (_m, alt: string, url: string) => {
    const cleanAlt = alt.trim();
    if (cleanAlt) return cleanAlt;
    const cleanUrl = url.trim();
    return /^https?:\/\//i.test(cleanUrl) ? cleanUrl : '';
  });
  text = text.replace(/\[([^\]]+)\]\(([^)]+)\)/g, (_m, label: string, url: string) => {
    const cleanLabel = label.trim();
    const cleanUrl = url.trim();
    if (/^https?:\/\//i.test(cleanUrl) && cleanUrl !== cleanLabel) {
      return `${cleanLabel} (${cleanUrl})`;
    }
    return cleanLabel;
  });
  text = text.replace(/\*\*\*(.+?)\*\*\*/g, '$1');
  text = text.replace(/\*\*(.+?)\*\*/g, '$1');
  text = text.replace(/__(.+?)__/g, '$1');
  text = text.replace(/~~(.+?)~~/g, '$1');
  text = text.replace(/(?<!\*)\*(?!\*)(.+?)(?<!\*)\*(?!\*)/g, '$1');
  text = text.replace(/(?<![\w\\])_(?!_)(.+?)(?<!_)_(?!\w)/g, '$1');

  if (stashed.length === 0) return text;
  const restoreRe = new RegExp(`${open}(\\d+)${close}`, 'g');
  return text.replace(restoreRe, (_m, index: string) => stashed[Number(index)] ?? '');
}

export function markdownToPlainText(markdown: string): string {
  const lines = markdown.replace(/\r\n/g, '\n').split('\n');
  const out: string[] = [];
  let inFence: { ch: string; len: number } | null = null;

  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i]!;
    if (inFence) {
      const closeRe = new RegExp(`^ {0,3}${inFence.ch}{${inFence.len},}[ \\t]*$`);
      if (closeRe.test(line)) {
        inFence = null;
        continue;
      }
      out.push(line);
      continue;
    }

    const fence = line.match(/^ {0,3}(`{3,}|~{3,})/);
    if (fence) {
      const marker = fence[1]!;
      inFence = { ch: marker[0]!, len: marker.length };
      continue;
    }

    if (/^\s*(-{3,}|\*{3,}|_{3,})\s*$/.test(line)) {
      out.push('---');
      continue;
    }

    // Markdown table separator line — skip visual dashes row.
    if (/^\s*\|?\s*:?-{3,}:?\s*(\|\s*:?-{3,}:?\s*)+\|?\s*$/.test(line)) {
      continue;
    }

    // Markdown table row: join cells cleanly with tabs.
    if (line.includes('|') && /^\s*\|?.*\|.*\|?\s*$/.test(line)) {
      const nextIsSep =
        i + 1 < lines.length &&
        /^\s*\|?\s*:?-{3,}:?\s*(\|\s*:?-{3,}:?\s*)+\|?\s*$/.test(lines[i + 1]!);
      const prevWasTable =
        i > 0 &&
        (/^\s*\|?\s*:?-{3,}:?\s*(\|\s*:?-{3,}:?\s*)+\|?\s*$/.test(lines[i - 1]!) ||
          (lines[i - 1]!.includes('|') && out.length > 0 && out[out.length - 1]!.includes('\t')));
      if (nextIsSep || prevWasTable) {
        const cells = line
          .trim()
          .replace(/^\|/, '')
          .replace(/\|$/, '')
          .split(/(?<!\\)\|/)
          .map((c) => stripInlineMarkdown(c.trim().replace(/\\\|/g, '|')));
        out.push(cells.join('\t'));
        continue;
      }
    }

    const heading = line.match(/^ {0,3}#{1,6}\s+(.+?)(?:\s+#+)?\s*$/);
    if (heading) {
      out.push(stripInlineMarkdown(heading[1]!));
      continue;
    }

    const quote = line.match(/^\s*>\s?(.*)$/);
    if (quote) {
      out.push(stripInlineMarkdown(quote[1]!));
      continue;
    }

    const task = line.match(/^( *)([-*+])\s+\[( |x|X)\]\s+(.*)$/);
    if (task) {
      const checked = task[3]!.toLowerCase() === 'x' ? '[x]' : '[ ]';
      out.push(`${task[1]}${checked} ${stripInlineMarkdown(task[4]!)}`);
      continue;
    }

    const ul = line.match(/^( *)([-*+])\s+(.*)$/);
    if (ul) {
      out.push(`${ul[1]}• ${stripInlineMarkdown(ul[3]!)}`);
      continue;
    }

    const ol = line.match(/^( *)(\d+)\.\s+(.*)$/);
    if (ol) {
      out.push(`${ol[1]}${ol[2]}. ${stripInlineMarkdown(ol[3]!)}`);
      continue;
    }

    out.push(stripInlineMarkdown(line));
  }

  return out
    .join('\n')
    .replace(/\n{3,}/g, '\n\n')
    .trim();
}

export function buildSuggestedExportTitle(
  messages: readonly ExportMessage[],
  conversationTitle?: string,
): string {
  const title = resolveConversationTitle(messages, conversationTitle);
  if (title) return title.slice(0, 64).trim() || 'maka-message';
  const first = messages[0];
  if (first) {
    const plain = markdownToPlainText(first.markdown);
    const firstLine = plain
      .split('\n')
      .map((line) => line.trim())
      .find((line) => line.length > 0);
    if (firstLine) return firstLine.slice(0, 48).trim() || 'maka-message';
  }
  return 'maka-message';
}

export function formatMessagesAsMarkdown(
  messages: readonly ExportMessage[],
  options: MessageExportFormatOptions = {},
): string {
  if (messages.length === 0) return '';
  const title = resolveConversationTitle(messages, options.conversationTitle);
  const sections: string[] = [];

  if (title) {
    sections.push(`# ${title}`);
  }

  const blocks = messages.map((msg) => {
    const parts: string[] = [];
    const formattedTime = formatExportTimestamp(msg.timestamp, options);
    const meta = [msg.modelName, formattedTime].filter(Boolean).join(' · ');
    const heading = meta ? `**${msg.author}** · ${meta}` : `**${msg.author}**`;
    parts.push(heading);

    const body = msg.markdown.replace(/\r\n/g, '\n').trim();
    if (body) {
      parts.push(body);
    }

    if (msg.attachments && msg.attachments.length > 0) {
      const label = options.attachmentsHeading?.trim() || 'Attachments';
      const list = msg.attachments.map((att) => `- ${formatAttachmentLine(att)}`).join('\n');
      parts.push(`> **${label}**\n${list}`);
    }

    return parts.join('\n\n');
  });

  sections.push(blocks.join('\n\n---\n\n'));
  return `${sections.join('\n\n')}\n`;
}

export function formatMessagesAsPlainText(
  messages: readonly ExportMessage[],
  options: MessageExportFormatOptions = {},
): string {
  if (messages.length === 0) return '';
  const title = resolveConversationTitle(messages, options.conversationTitle);
  const sections: string[] = [];

  if (title) {
    sections.push(title);
  }

  const blocks = messages.map((msg) => {
    const parts: string[] = [];
    const formattedTime = formatExportTimestamp(msg.timestamp, options);
    const meta = [msg.modelName, formattedTime].filter(Boolean).join(' · ');
    parts.push(meta ? `${msg.author} · ${meta}` : msg.author);

    const body = markdownToPlainText(msg.markdown);
    if (body) {
      parts.push(body);
    }

    if (msg.attachments && msg.attachments.length > 0) {
      const label = options.attachmentsHeading?.trim() || 'Attachments';
      const list = msg.attachments.map((att) => `  - ${formatAttachmentLine(att)}`).join('\n');
      parts.push(`${label}:\n${list}`);
    }

    return parts.join('\n\n');
  });

  sections.push(blocks.join('\n\n----------------------------------------\n\n'));
  return `${sections.join('\n\n')}\n`;
}

function authorInitial(author: string): string {
  const trimmed = author.trim();
  if (!trimmed) return 'M';
  return Array.from(trimmed)[0]!.toUpperCase();
}

export function buildMessageExportHtml(
  messages: readonly ExportMessage[],
  options: MessageExportHtmlOptions = {},
): string {
  const theme = options.theme === 'dark' ? 'dark' : 'light';
  const title = resolveConversationTitle(messages, options.conversationTitle);
  const docTitle = title || buildSuggestedExportTitle(messages);
  const footerBrand = options.footerBrand?.trim() || 'Maka';

  const renderCodeBlock = (lang: string, raw: string): string => {
    const header = lang ? `<div class="code-lang">${escHtml(lang)}</div>` : '';
    const langAttr = lang ? ` class="language-${escHtml(lang)}"` : '';
    return `<div class="code-wrap">${header}<pre class="code-block"><code${langAttr}>${escHtml(raw)}</code></pre></div>`;
  };

  const isMulti = messages.length > 1;
  const countLabel = isMulti
    ? options.messageCountLabel?.trim() || `${messages.length} messages`
    : '';

  const renderedMessages = messages
    .map((msg) => {
      const time = formatExportTimestamp(msg.timestamp, options);
      const roleClass =
        msg.role === 'user'
          ? 'role-user'
          : msg.role === 'bot'
            ? 'role-bot'
            : msg.role === 'system'
              ? 'role-system'
              : 'role-assistant';
      const modelChip = msg.modelName
        ? `<span class="model-pill">${escHtml(msg.modelName)}</span>`
        : '';
      const timeHtml = time ? `<time class="msg-time">${escHtml(time)}</time>` : '';
      const bodyHtml = renderMarkdownToHtml(msg.markdown, {
        renderMermaidSvg: options.renderMermaidSvg,
        renderMathSvg: options.renderMathSvg,
        renderCodeBlock,
      });
      const attachmentsHtml =
        msg.attachments && msg.attachments.length > 0
          ? `<div class="attachments">${msg.attachments
              .map((att) => {
                const size = formatAttachmentBytes(att.bytes);
                return `<span class="att-chip"><span class="att-name">${escHtml(att.name)}</span>${size ? `<span class="att-size">${escHtml(size)}</span>` : ''}</span>`;
              })
              .join('')}</div>`
          : '';

      return `<article class="msg ${roleClass}">
  <header class="msg-head">
    <div class="msg-author">
      <span class="avatar" aria-hidden="true">${escHtml(authorInitial(msg.author))}</span>
      <span class="author-name">${escHtml(msg.author)}</span>
      ${modelChip}
    </div>
    ${timeHtml}
  </header>
  <div class="msg-body">
    ${bodyHtml}
  </div>
  ${attachmentsHtml}
</article>`;
    })
    .join('\n');

  const topTitleHtml =
    title || countLabel
      ? `<header class="card-head">${title ? `<span class="conv-title">${escHtml(title)}</span>` : '<span class="conv-title"></span>'}${countLabel ? `<span class="msg-count-pill">${escHtml(countLabel)}</span>` : ''}</header>`
      : '';
  const latestTimestamp = messages.reduce<number | null>(
    (acc, msg) =>
      typeof msg.timestamp === 'number' && Number.isFinite(msg.timestamp) ? msg.timestamp : acc,
    null,
  );
  const footerTime = formatExportTimestamp(latestTimestamp, options);

  const palette =
    theme === 'dark'
      ? {
          scheme: 'dark',
          outerBg: '#0d0f13',
          cardBg: '#161920',
          cardBorder: '#262b36',
          cardShadow: '0 8px 28px rgba(0, 0, 0, 0.36)',
          text: '#eceef2',
          muted: '#8f96a6',
          divider: '#232833',
          userMsgBg: '#1b1f29',
          userAvatarBg: '#252b38',
          userAvatarFg: '#d6dce8',
          aiAvatarBg: '#1c2a42',
          aiAvatarFg: '#7ab3ff',
          botAvatarBg: '#132c29',
          botAvatarFg: '#5eead4',
          pillBg: '#20242e',
          pillBorder: '#2e3442',
          codeBg: '#222733',
          preBg: '#11141a',
          preBorder: '#252a36',
          preHeaderBg: '#181c24',
          quoteBorder: '#3b4354',
          quoteBg: '#1a1e27',
          tableBorder: '#2a303d',
          tableHeadBg: '#1b2029',
          link: '#6ea8fe',
        }
      : {
          scheme: 'light',
          outerBg: '#f3f4f6',
          cardBg: '#ffffff',
          cardBorder: '#e4e7ec',
          cardShadow: '0 1px 2px rgba(16, 24, 40, 0.04), 0 8px 24px rgba(16, 24, 40, 0.06)',
          text: '#18181b',
          muted: '#6b7280',
          divider: '#eceef2',
          userMsgBg: '#f8fafc',
          userAvatarBg: '#eef0f4',
          userAvatarFg: '#374151',
          aiAvatarBg: '#ebf3ff',
          aiAvatarFg: '#1d4ed8',
          botAvatarBg: '#e7f7f2',
          botAvatarFg: '#0f766e',
          pillBg: '#f4f5f7',
          pillBorder: '#e5e7eb',
          codeBg: '#f3f4f6',
          preBg: '#f8fafc',
          preBorder: '#e5e7eb',
          preHeaderBg: '#f1f5f9',
          quoteBorder: '#cbd5e1',
          quoteBg: '#f8fafc',
          tableBorder: '#e2e8f0',
          tableHeadBg: '#f8fafc',
          link: '#1d4ed8',
        };

  return `<!doctype html>
<html lang="en" data-theme="${theme}">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=720, initial-scale=1" />
  <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:;" />
  <title>${escHtml(docTitle)}</title>
  <style>
    :root { color-scheme: ${palette.scheme}; }
    * { box-sizing: border-box; }
    html, body {
      margin: 0;
      padding: 0;
      width: 720px;
      background: ${palette.outerBg};
      color: ${palette.text};
      font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Segoe UI", "Noto Sans CJK SC", sans-serif;
      font-size: 15px;
      line-height: 1.68;
      -webkit-font-smoothing: antialiased;
      text-rendering: optimizeLegibility;
    }
    #export-root {
      width: 720px;
      padding: 24px;
      display: flow-root;
    }
    .card {
      background: ${palette.cardBg};
      border: 1px solid ${palette.cardBorder};
      border-radius: 14px;
      box-shadow: ${palette.cardShadow};
      overflow: hidden;
    }
    .card-head {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 12px;
      padding: 13px 24px;
      border-bottom: 1px solid ${palette.divider};
    }
    .conv-title {
      font-size: 13px;
      font-weight: 600;
      color: ${palette.text};
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
      min-width: 0;
    }
    .msg-count-pill {
      font-size: 11.5px;
      font-weight: 500;
      color: ${palette.muted};
      background: ${palette.pillBg};
      border: 1px solid ${palette.pillBorder};
      border-radius: 999px;
      padding: 2px 9px;
      white-space: nowrap;
      flex-shrink: 0;
      font-variant-numeric: tabular-nums;
    }
    .msg {
      padding: 22px 24px;
    }
    .card-multi .msg {
      padding: 18px 24px 20px;
    }
    .card-multi .msg.role-user {
      background: ${palette.userMsgBg};
    }
    .msg + .msg {
      border-top: 1px solid ${palette.divider};
    }
    .msg-head {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 12px;
      margin-bottom: 14px;
    }
    .msg-author {
      display: flex;
      align-items: center;
      gap: 9px;
      min-width: 0;
    }
    .avatar {
      width: 26px;
      height: 26px;
      border-radius: 999px;
      display: inline-flex;
      align-items: center;
      justify-content: center;
      font-size: 12px;
      font-weight: 600;
      flex-shrink: 0;
    }
    .role-user .avatar {
      background: ${palette.userAvatarBg};
      color: ${palette.userAvatarFg};
    }
    .role-assistant .avatar, .role-system .avatar {
      background: ${palette.aiAvatarBg};
      color: ${palette.aiAvatarFg};
    }
    .role-bot .avatar {
      background: ${palette.botAvatarBg};
      color: ${palette.botAvatarFg};
    }
    .author-name {
      font-size: 14px;
      font-weight: 600;
      color: ${palette.text};
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .model-pill {
      font-size: 11px;
      font-weight: 500;
      color: ${palette.muted};
      background: ${palette.pillBg};
      border: 1px solid ${palette.pillBorder};
      border-radius: 999px;
      padding: 1px 8px;
      white-space: nowrap;
    }
    .msg-time {
      font-size: 12px;
      color: ${palette.muted};
      font-variant-numeric: tabular-nums;
      white-space: nowrap;
      flex-shrink: 0;
    }
    .msg-body {
      min-width: 0;
      overflow-wrap: break-word;
      word-break: break-word;
    }
    .msg-body > :first-child { margin-top: 0; }
    .msg-body > :last-child { margin-bottom: 0; }
    .msg-body h1, .msg-body h2, .msg-body h3, .msg-body h4, .msg-body h5, .msg-body h6 {
      margin: 1.25em 0 0.5em;
      line-height: 1.32;
      font-weight: 650;
      letter-spacing: -0.01em;
    }
    .msg-body h1 { font-size: 1.48em; }
    .msg-body h2 { font-size: 1.26em; }
    .msg-body h3 { font-size: 1.12em; }
    .msg-body p { margin: 0.68em 0; }
    .msg-body a { color: ${palette.link}; text-decoration: none; overflow-wrap: anywhere; }
    .msg-body code {
      font-family: ui-monospace, SFMono-Regular, "SF Mono", Menlo, Monaco, Consolas, monospace;
      font-size: 0.87em;
      background: ${palette.codeBg};
      padding: 0.14em 0.38em;
      border-radius: 4px;
      overflow-wrap: anywhere;
    }
    .code-wrap {
      margin: 0.9em 0;
      border: 1px solid ${palette.preBorder};
      border-radius: 9px;
      overflow: hidden;
      background: ${palette.preBg};
    }
    .code-lang {
      padding: 5px 12px;
      font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
      font-size: 11px;
      color: ${palette.muted};
      background: ${palette.preHeaderBg};
      border-bottom: 1px solid ${palette.preBorder};
    }
    .code-wrap pre.code-block {
      margin: 0;
      padding: 12px 14px;
      background: transparent;
      border: 0;
      border-radius: 0;
      overflow-x: hidden;
    }
    pre.code-block {
      margin: 0.9em 0;
      padding: 12px 14px;
      background: ${palette.preBg};
      border: 1px solid ${palette.preBorder};
      border-radius: 9px;
    }
    pre.code-block code {
      display: block;
      background: transparent;
      padding: 0;
      font-size: 12.5px;
      line-height: 1.56;
      white-space: pre-wrap;
      overflow-wrap: anywhere;
      word-break: break-word;
    }
    .msg-body blockquote {
      margin: 0.85em 0;
      padding: 8px 14px;
      border-left: 3px solid ${palette.quoteBorder};
      background: ${palette.quoteBg};
      border-radius: 0 6px 6px 0;
      color: ${palette.muted};
    }
    .msg-body blockquote > :first-child { margin-top: 0; }
    .msg-body blockquote > :last-child { margin-bottom: 0; }
    .msg-body ul, .msg-body ol {
      margin: 0.65em 0;
      padding-left: 1.5em;
    }
    .msg-body li { margin: 0.28em 0; }
    .msg-body .task-item { list-style: none; margin-left: -1.3em; }
    .msg-body table {
      width: 100%;
      border-collapse: collapse;
      margin: 0.9em 0;
      font-size: 13.5px;
    }
    .msg-body th, .msg-body td {
      border: 1px solid ${palette.tableBorder};
      padding: 7px 10px;
      text-align: left;
      vertical-align: top;
      overflow-wrap: anywhere;
    }
    .msg-body th {
      background: ${palette.tableHeadBg};
      font-weight: 600;
    }
    .msg-body img {
      max-width: 100%;
      height: auto;
      border-radius: 8px;
      margin: 6px 0;
    }
    .msg-body hr {
      border: 0;
      border-top: 1px solid ${palette.divider};
      margin: 1.2em 0;
    }
    .math-block, .diagram-block {
      margin: 0.95em 0;
      padding: 10px;
      text-align: center;
      overflow: hidden;
    }
    .math-block svg, .diagram-block svg { max-width: 100%; height: auto; }
    .inline-math svg { vertical-align: middle; display: inline-block; }
    .attachments {
      display: flex;
      flex-wrap: wrap;
      gap: 6px;
      margin-top: 14px;
    }
    .att-chip {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      padding: 4px 10px;
      border-radius: 7px;
      border: 1px solid ${palette.pillBorder};
      background: ${palette.pillBg};
      font-size: 12px;
      color: ${palette.text};
      max-width: 100%;
    }
    .att-name {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .att-size {
      color: ${palette.muted};
      font-variant-numeric: tabular-nums;
      flex-shrink: 0;
    }
    .card-foot {
      display: flex;
      align-items: center;
      justify-content: space-between;
      padding: 11px 24px;
      border-top: 1px solid ${palette.divider};
      font-size: 11.5px;
      color: ${palette.muted};
    }
    .brand {
      font-weight: 600;
      letter-spacing: 0.01em;
    }
  </style>
</head>
<body>
  <div id="export-root">
    <main class="${isMulti ? 'card card-multi' : 'card'}">
      ${topTitleHtml}
      ${renderedMessages}
      <footer class="card-foot">
        <span class="brand">${escHtml(footerBrand)}</span>
        ${footerTime ? `<span class="msg-time">${escHtml(footerTime)}</span>` : ''}
      </footer>
    </main>
  </div>
</body>
</html>`;
}
