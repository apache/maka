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

import type { TextViewBlock, TextViewInline } from 'nsh/base';

export type BodyFormat = 'md' | 'txt';

// A selection is already rendered text. Never interpret it as another Markdown document.
export function literalText(text: string, format: BodyFormat) {
  if (format === 'txt') return text;
  if (/^[ \t]|[\r\n]/.test(text)) return code(text, true);
  return escapeBlockStarts(escapeInline(text));
}

function escapeInline(text: string) {
  return text.replace(/[\\`*_[\]<>~|&#$]/g, '\\$&');
}

// Check assembled lines, not individual spans: punctuation after emphasis is still mid-line.
function escapeBlockStarts(text: string) {
  return (
    text
      .replace(/^([ \t]*)([+-](?=[ \t]|$)|-(?=[- \t]*$)|=(?==*[ \t]*$))/gm, '$1\\$2')
      .replace(/^([ \t]*\d{1,9})([.)])(?=[ \t]|$)/gm, '$1\\$2')
      // A backslash inside an indented code block would itself become visible.
      .replace(/^ {4}/gm, '&#32;   ')
      .replace(/^( {0,3})\t/gm, '$1&#9;')
  );
}

function code(text: string, block: boolean, language?: string) {
  let size = block ? 3 : 1;
  for (const ticks of text.matchAll(/`+/g)) size = Math.max(size, ticks[0].length + 1);
  const fence = '`'.repeat(size);
  const padding = block ? '\n' : /^`|`$/.test(text) ? ' ' : '';
  const info = language && /^[a-zA-Z0-9_+#.-]+$/.test(language) ? language : '';
  return fence + info + padding + text + padding + fence;
}

export function projectInlines(nodes: TextViewInline[], format: BodyFormat, image = false): string {
  const md = format === 'md';
  return nodes
    .map((node): string => {
      switch (node.type) {
        case 'text':
          return md ? escapeInline(node.text) : node.text;
        case 'code':
          return md ? code(node.code, false) : node.code;
        case 'keyboard':
          return md ? code(node.text, false) : node.text;
        case 'break':
          return md ? '  \n' : '\n';
        case 'math':
          return md ? '$' + node.tex + '$' : node.tex;
        case 'image':
        case 'custom':
        case 'footnoteReference':
          return '';
        default: {
          const content = projectInlines(node.content, format, image);
          if (image && node.type === 'strikethrough' && content) return '~~' + content + '~~';
          if (!md || !content) return content;
          const mark =
            node.type === 'strong'
              ? '**'
              : node.type === 'emphasis'
                ? '*'
                : node.type === 'strikethrough'
                  ? '~~'
                  : '';
          return mark + content + mark;
        }
      }
    })
    .join('');
}

// Rebuild both formats from visible nodes only. Raw Markdown can carry private link
// targets, attachment URLs, comments, disclosure bodies and reference definitions.
export function projectBody(blocks: TextViewBlock[], format: BodyFormat): string {
  const md = format === 'md';
  const blockText = (block: TextViewBlock): string => {
    switch (block.type) {
      case 'paragraph':
      case 'details': {
        const body = projectInlines(
          block.type === 'paragraph' ? block.content : block.summary,
          format,
        );
        return md ? escapeBlockStarts(body) : body;
      }
      case 'heading': {
        const title = projectInlines(block.content, format);
        return md && title ? '#'.repeat(block.level) + ' ' + title : title;
      }
      case 'codeBlock':
        return md ? code(block.code, true, block.language) : block.code;
      case 'math':
        return md ? '$$\n' + block.tex + '\n$$' : block.tex;
      case 'rule':
        return md ? '---' : '';
      case 'custom':
        return '';
      case 'blockquote': {
        const body = projectBody(block.children, format);
        return md && body ? body.replace(/^/gm, '> ') : body;
      }
      case 'list':
        return block.items
          .map((item, index) => {
            const body = projectBody(item.children, format);
            if (!md || !body) return body;
            const marker = block.ordered ? String((block.start ?? 1) + index) + '. ' : '- ';
            const task = item.checked == null ? '' : item.checked ? '[x] ' : '[ ] ';
            return marker + task + body.replaceAll('\n', '\n' + ' '.repeat(marker.length));
          })
          .filter(Boolean)
          .join('\n');
      case 'table': {
        const rows = [block.head, ...(block.rows ?? [])]
          .filter((row) => row.length)
          .map((row) =>
            row.map((cell) => {
              const text = projectInlines(cell.content, format).replace(/\s*\n\s*/g, ' ');
              return md
                ? text.replace(/\\*\|/g, (part) => (part.length % 2 ? '\\' + part : part))
                : text;
            }),
          );
        if (!rows.some((row) => row.some(Boolean))) return '';
        if (!md) return rows.map((row) => row.join('\t')).join('\n');
        rows.splice(
          1,
          0,
          rows[0].map(() => '---'),
        );
        return rows.map((row) => '| ' + row.join(' | ') + ' |').join('\n');
      }
    }
  };
  return blocks
    .map(blockText)
    .filter((body) => body.trim())
    .join('\n\n');
}
