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

import { OffscreenCanvas, token, type CanvasRenderingContext2D } from 'nsh';
import { TextView, type TextViewBlock } from 'nsh/base';
import type { HistoryRow } from '../../state/chat';
import { projectInlines } from './bodyExport';
import { withinPreviewBudget } from './replyShare';

export class ImageTooLarge extends Error {}

export const replyImageWidth = 432;
const width = replyImageWidth;
const inset = 20;
const maxHeight = 4096;
// Clipboard.writeImage needs both the encoded bytes and a base64 data URL.
const maxPngBytes = 4 * 1024 * 1024;
// Dismissing the preview cannot cancel a submitted native bitmap render.
let encoding: Promise<void> = Promise.resolve();
const body = '16px system-ui';
const heading = '600 20px system-ui';
const code = '14px monospace';
const cell = '14px system-ui';
const lineHeight = 24;

function wrap(ctx: CanvasRenderingContext2D, text: string, available: number) {
  if (available <= 0) throw new ImageTooLarge();
  const lines: string[] = [];
  for (const line of text.replaceAll('\t', '    ').split('\n')) {
    if (lines.length * lineHeight > maxHeight) throw new ImageTooLarge();
    if (line.length <= 128 && ctx.measureText(line).width <= available) {
      lines.push(line);
      continue;
    }
    // QuickJS lacks Intl.Segmenter. Keep marks, flags, modifiers and joined emoji together.
    const clusters = line.match(
      /\p{Regional_Indicator}{2}|.[\p{M}\p{Emoji_Modifier}\u{E0020}-\u{E007F}]*(?:\u200d.[\p{M}\p{Emoji_Modifier}]*)*/gsu,
    )!;
    let start = 0;
    while (start < clusters.length) {
      if (lines.length * lineHeight > maxHeight) throw new ImageTooLarge();
      let end = start;
      let high = Math.min(clusters.length, start + 128);
      while (end < high) {
        const mid = Math.ceil((end + high) / 2);
        if (ctx.measureText(clusters.slice(start, mid).join('')).width <= available) end = mid;
        else high = mid - 1;
      }
      if (end === start) throw new ImageTooLarge();
      if (end < clusters.length && ctx.font !== code) {
        for (let i = end; i > start + (end - start) / 2; i--) {
          if (clusters[i - 1] === ' ') {
            end = i;
            break;
          }
        }
      }
      lines.push(clusters.slice(start, end).join(''));
      start = end;
    }
  }
  return lines;
}

export async function renderReplyImage(rows: readonly HistoryRow[], alive: () => boolean) {
  const previous = encoding;
  let release!: () => void;
  encoding = new Promise<void>((resolve) => (release = resolve));
  await previous;
  try {
    if (!alive()) return null;
    return await render(rows);
  } finally {
    release();
  }
}

async function render(rows: readonly HistoryRow[]) {
  if (!withinPreviewBudget(rows)) throw new ImageTooLarge();
  const measure = new OffscreenCanvas(1, 1).getContext('2d');
  const draw: ((ctx: CanvasRenderingContext2D) => void)[] = [];
  let y = inset;
  let hasText = false;
  const accessible: string[] = [];
  const advance = (height: number) => {
    y += height;
    if (y + inset > maxHeight) throw new ImageTooLarge();
  };
  const rect = (x: number, top: number, w: number, h: number, color: string) => {
    draw.push((ctx) => {
      ctx.fillStyle = color;
      ctx.fillRect(x, top, w, h);
    });
  };
  const write = (
    lines: string[],
    font: string,
    x: number,
    top: number,
    w: number,
    announce = true,
  ) => {
    if (announce) accessible.push(lines.join('\n'));
    draw.push((ctx) => {
      ctx.font = font;
      ctx.fillStyle = token('foreground');
      lines.forEach((line, i) => ctx.fillText(line, x, top + (i + 0.5) * lineHeight, w));
    });
  };
  function layout(blocks: TextViewBlock[], x: number) {
    const w = width - inset - x;
    for (const block of blocks) {
      switch (block.type) {
        case 'paragraph':
        case 'heading':
        case 'details':
        case 'codeBlock':
        case 'math': {
          const text =
            block.type === 'codeBlock'
              ? block.code
              : block.type === 'math'
                ? block.tex
                : projectInlines(
                    block.type === 'details' ? block.summary : block.content,
                    'txt',
                    true,
                  );
          if (!text.trim()) break;
          hasText = true;
          const font =
            block.type === 'heading' ? heading : block.type === 'codeBlock' ? code : body;
          const pad = font === code ? 10 : 0;
          measure.font = font;
          const lines = wrap(measure, text, w - pad * 2);
          const height = lines.length * lineHeight + pad * 2;
          if (pad) rect(x, y, w, height, token('inline-card'));
          write(lines, font, x + pad, y + pad, w - pad * 2);
          advance(height + 10);
          break;
        }
        case 'blockquote': {
          const top = y;
          if (block.alert) {
            hasText = true;
            measure.font = body;
            const label = block.alert.toUpperCase();
            const lines = wrap(measure, label, w - 14);
            write(lines, body, x + 14, y, w - 14);
            advance(lines.length * lineHeight + 10);
          }
          layout(block.children, x + 14);
          if (y > top) rect(x, top, 3, y - top - 10, token('separator'));
          break;
        }
        case 'list':
          block.items.forEach((item, index) => {
            const marker =
              item.checked !== undefined
                ? item.checked
                  ? '☑'
                  : '☐'
                : block.ordered
                  ? String((block.start ?? 1) + index) + '.'
                  : '•';
            measure.font = body;
            const indent = Math.ceil(measure.measureText(marker).width) + 10;
            const top = y;
            const slot = accessible.length;
            accessible.push('');
            layout(item.children, x + indent);
            if (y > top) {
              accessible[slot] = marker;
              write([marker], body, x, top, indent, false);
            }
          });
          break;
        case 'table': {
          const rows = [block.head, ...(block.rows ?? [])];
          const columns = Math.max(
            ...rows.map((row) => row.reduce((n, c) => n + (c.colspan ?? 1), 0)),
          );
          const unit = w / columns;
          for (const row of rows) {
            if (!row.length) continue;
            const header = row === block.head;
            const font = header ? '600 14px system-ui' : cell;
            measure.font = font;
            const cells = row.map((c) => {
              const size = unit * (c.colspan ?? 1);
              const text = projectInlines(c.content, 'txt', true);
              if (text.trim()) hasText = true;
              return { size, lines: wrap(measure, text, size - 16) };
            });
            const height = Math.max(...cells.map((c) => c.lines.length)) * lineHeight + 12;
            if (header) rect(x, y, w, height, token('inline-card'));
            let left = x;
            for (const c of cells) {
              write(c.lines, font, left + 8, y + 6, c.size - 16);
              left += c.size;
            }
            rect(x, y + height - 1, w, 1, token('separator'));
            advance(height);
          }
          advance(10);
          break;
        }
        case 'rule':
          rect(x, y, w, 1, token('separator'));
          advance(11);
          break;
        case 'custom':
          break;
      }
    }
  }
  for (const row of rows) layout(TextView.parse(row.text).blocks, inset);
  if (!hasText) return null;
  const height = y + inset - 10;
  const canvas = new OffscreenCanvas(width, height);
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = token('canvas');
  ctx.fillRect(0, 0, width, height);
  ctx.textBaseline = 'middle';
  for (const paint of draw) paint(ctx);
  const png = await canvas.convertToBlob({ type: 'image/png', scale: 2 });
  if (png.size > maxPngBytes) throw new ImageTooLarge();
  return { png, width, height, accessible: accessible.filter(Boolean).join('\n') };
}
