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

export class ImageTooLarge extends Error {}

export const replyImageWidth = 432;
const width = replyImageWidth;
const inset = 20;
// NSH rounds scaled dimensions up after converting scale to f32. Leave one
// pixel of headroom and target ~27 MiB of BGRA before ImageIO encoding.
const maxSide = 16_384;
const targetPixels = 7_000_000;
// Dismissing the preview cannot cancel a submitted native bitmap render.
let encoding: Promise<void> = Promise.resolve();
const body = '16px system-ui';
const heading = '600 20px system-ui';
const code = '14px monospace';
const cell = '14px system-ui';
const lineHeight = 24;

function* wrap(ctx: CanvasRenderingContext2D, text: string, available: number) {
  if (available <= 0) throw new ImageTooLarge();
  const lines: string[] = [];
  for (const line of text.replaceAll('\t', '    ').split('\n')) {
    yield;
    if (line.length <= 128 && ctx.measureText(line).width <= available) {
      lines.push(line);
      continue;
    }
    // QuickJS lacks Intl.Segmenter. Keep marks, flags, modifiers and joined emoji together.
    const matches = line.matchAll(
      /\p{Regional_Indicator}{2}|.[\p{M}\p{Emoji_Modifier}\u{E0020}-\u{E007F}]*(?:\u200d.[\p{M}\p{Emoji_Modifier}]*)*/gsu,
    );
    const clusters: string[] = [];
    while (true) {
      while (clusters.length < 128) {
        const next = matches.next();
        if (next.done) break;
        clusters.push(next.value[0]);
      }
      if (!clusters.length) break;
      yield;
      let end = 0;
      let high = clusters.length;
      while (end < high) {
        const mid = Math.ceil((end + high) / 2);
        if (ctx.measureText(clusters.slice(0, mid).join('')).width <= available) end = mid;
        else high = mid - 1;
      }
      if (!end) throw new ImageTooLarge();
      if (end < clusters.length && ctx.font !== code) {
        for (let i = end; i > end / 2; i--) {
          if (clusters[i - 1] === ' ') {
            end = i;
            break;
          }
        }
      }
      lines.push(clusters.splice(0, end).join(''));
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
    return await render(rows, alive);
  } finally {
    release();
  }
}

async function render(rows: readonly HistoryRow[], alive: () => boolean) {
  const measure = new OffscreenCanvas(1, 1).getContext('2d');
  const draw: ((ctx: CanvasRenderingContext2D) => void)[] = [];
  let y = inset;
  let hasText = false;
  const accessible: string[] = [];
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
  function* layout(blocks: TextViewBlock[], x: number): Generator<void> {
    const w = width - inset - x;
    for (const block of blocks) {
      yield;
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
          const lines = yield* wrap(measure, text, w - pad * 2);
          const height = lines.length * lineHeight + pad * 2;
          if (pad) rect(x, y, w, height, token('inline-card'));
          write(lines, font, x + pad, y + pad, w - pad * 2);
          y += height + 10;
          break;
        }
        case 'blockquote': {
          const top = y;
          if (block.alert) {
            hasText = true;
            measure.font = body;
            const label = block.alert.toUpperCase();
            const lines = yield* wrap(measure, label, w - 14);
            write(lines, body, x + 14, y, w - 14);
            y += lines.length * lineHeight + 10;
          }
          yield* layout(block.children, x + 14);
          if (y > top) rect(x, top, 3, y - top - 10, token('separator'));
          break;
        }
        case 'list':
          for (const [index, item] of block.items.entries()) {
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
            yield* layout(item.children, x + indent);
            if (y > top) {
              accessible[slot] = marker;
              write([marker], body, x, top, indent, false);
            }
          }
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
            const cells = [];
            for (const c of row) {
              const size = unit * (c.colspan ?? 1);
              const text = projectInlines(c.content, 'txt', true);
              if (text.trim()) hasText = true;
              cells.push({ size, lines: yield* wrap(measure, text, size - 16) });
            }
            const height = Math.max(...cells.map((c) => c.lines.length)) * lineHeight + 12;
            if (header) rect(x, y, w, height, token('inline-card'));
            let left = x;
            for (const c of cells) {
              write(c.lines, font, left + 8, y + 6, c.size - 16);
              left += c.size;
            }
            rect(x, y + height - 1, w, 1, token('separator'));
            y += height;
          }
          y += 10;
          break;
        }
        case 'rule':
          rect(x, y, w, 1, token('separator'));
          y += 11;
          break;
        case 'custom':
          break;
      }
    }
  }
  // Yield between measured lines, including inside a single long code block.
  let deadline = Date.now() + 8;
  for (const row of rows) {
    for (const _ of layout(TextView.parse(row.text).blocks, inset)) {
      if (Date.now() < deadline) continue;
      await new Promise<void>((resolve) => setTimeout(resolve, 0));
      if (!alive()) return null;
      deadline = Date.now() + 8;
    }
  }
  if (!hasText) return null;
  const height = y + inset - 10;
  const canvas = new OffscreenCanvas(width, height);
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = token('canvas');
  ctx.fillRect(0, 0, width, height);
  ctx.textBaseline = 'middle';
  for (const paint of draw) paint(ctx);
  const scale = Math.min(2, (maxSide - 1) / height, Math.sqrt(targetPixels / (width * height)));
  const png = await canvas.convertToBlob({ type: 'image/png', scale });
  if (!alive()) return null;
  return { png, width, height, accessible: accessible.filter(Boolean).join('\n') };
}
