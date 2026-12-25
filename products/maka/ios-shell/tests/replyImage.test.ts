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

import assert from 'node:assert/strict';
import test from 'node:test';
import { build } from 'esbuild';
import { fileURLToPath } from 'node:url';

const entry = fileURLToPath(new URL('../app/screens/chats/replyImage.ts', import.meta.url));
const bundle = await build({
  entryPoints: [entry],
  bundle: true,
  write: false,
  format: 'esm',
  platform: 'node',
  plugins: [
    {
      name: 'canvas-boundary',
      setup(build) {
        build.onResolve({ filter: /^(nsh|nsh\/base|\.\/bodyExport)$/ }, (args) => ({
          path: args.path,
          namespace: 'fake',
        }));
        build.onLoad({ filter: /.*/, namespace: 'fake' }, (args) => {
          const modules: Record<string, string> = {
            nsh: `export const token = x => x;
            export class OffscreenCanvas {
              constructor(width, height) { this.width = width; this.height = height; }
              getContext() { return { font: '', measureText: text => ({ width: text.length * 10 }),
                fillRect() {}, fillText(text, x, y) { globalThis.replyImageDraw.push({ text, y }); } }; }
              async convertToBlob({ scale }) {
                const pixels = n => Math.ceil(Math.fround(n) * Math.fround(scale));
                return { size: 5 * 1024 * 1024, width: pixels(this.width), height: pixels(this.height) };
              }
            }`,
            'nsh/base':
              'export const TextView = { parse: text => ({ blocks: JSON.parse(text) }) };',
            './bodyExport':
              "export const projectInlines = nodes => nodes.map(n => n.text).join('');",
          };
          return { contents: modules[args.path], loader: 'js' };
        });
      },
    },
  ],
});
const { renderReplyImage } = await import(
  `data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].contents).toString('base64')}`
);
const paragraph = (text: string) => ({ type: 'paragraph', content: [{ type: 'text', text }] });
const render = async (blocks: unknown[]) => {
  (globalThis as typeof globalThis & { replyImageDraw: unknown[] }).replyImageDraw = [];
  return renderReplyImage([{ text: JSON.stringify(blocks) }], () => true);
};

test('image accessibility reads markers before nested items and ignores empty items', async () => {
  const result = await render([
    {
      type: 'list',
      items: [
        { children: [{ type: 'custom' }] },
        {
          checked: true,
          children: [
            paragraph('outer'),
            { type: 'list', items: [{ children: [paragraph('inner')] }] },
          ],
        },
        { children: [paragraph('last')] },
      ],
    },
  ]);
  assert.equal(result.accessible, '☑\nouter\n•\ninner\n•\nlast');
});

test('wrapped alert label reserves every line before its child', async () => {
  let block: unknown = { type: 'blockquote', alert: 'warning', children: [paragraph('Z')] };
  for (let i = 0; i < 24; i++) block = { type: 'blockquote', children: [block] };
  const result = await render([block]);
  assert.match(result.accessible, /WARN\nING\nZ/);
  const draw = (globalThis as typeof globalThis & { replyImageDraw: { text: string; y: number }[] })
    .replyImageDraw;
  const lastLabel = draw.find((op) => op.text === 'ING')!;
  const child = draw.find((op) => op.text === 'Z')!;
  assert.ok(child.y - lastLabel.y >= 24);
});

test('a long unbroken reply fits one PNG without losing its tail', async () => {
  const text = 'x'.repeat(40000) + '最後';
  const { png } = await render([paragraph(text)]);
  assert.ok(png.height > 8192 && png.height <= 16384);
  const draw = (globalThis as typeof globalThis & { replyImageDraw: { text: string }[] })
    .replyImageDraw;
  assert.equal(draw.map((line) => line.text).join(''), text);
});

test('medium replies retain extra density within the bitmap budget', async () => {
  const { png, width, height } = await render([paragraph('x'.repeat(17000))]);
  assert.ok(png.width > width && png.height > height);
  assert.ok(png.width * png.height * 4 <= 27 * 1024 * 1024);
});
