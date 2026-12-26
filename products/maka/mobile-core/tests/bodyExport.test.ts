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
import { literalText, projectBody } from '../app/screens/chats/bodyExport.ts';

test('literal export protects block markers on every line but leaves prose and txt alone', () => {
  const prose = 'A - B + C, v1.2, 1) end.\n-5\n+foo\n1.example\n1)text';
  const text = '- one\r\n + two\n  1. three\n   42) four\nTitle\n===\n--\n---\n-- --\n' + prose;
  assert.equal(literalText(text, 'txt'), text);
  assert.equal(literalText(text, 'md'), '```\n' + text + '\n```');
  assert.equal(literalText('  indented', 'md'), '```\n  indented\n```');
  assert.equal(literalText('code\n```', 'md'), '````\ncode\n```\n````');
  assert.equal(literalText('- one', 'md'), '\\- one');
  assert.equal(literalText('1. two', 'md'), '1\\. two');
  assert.equal(literalText('1) two', 'md'), '1\\) two');
  assert.equal(literalText('---', 'md'), '\\---');
  assert.equal(literalText('===', 'md'), '\\===');
  assert.equal(literalText('v1.2 + text', 'md'), 'v1.2 + text');
});

test('code exports retain only safe language identifiers', () => {
  const render = (language: string) =>
    projectBody([{ type: 'codeBlock', language, code: 'let x = 1;' }], 'md');
  assert.equal(render('rust'), '```rust\nlet x = 1;\n```');
  assert.equal(render('rust\n```'), '```\nlet x = 1;\n```');
});

test('generated Markdown survives while literal paragraph starts across spans are escaped', () => {
  assert.equal(
    projectBody(
      [
        {
          type: 'paragraph',
          content: [
            { type: 'strong', content: [{ type: 'text', text: 'A' }] },
            { type: 'text', text: ' - B' },
            { type: 'break' },
            { type: 'text', text: '1' },
            { type: 'text', text: '. example' },
          ],
        },
        { type: 'rule' },
        {
          type: 'list',
          ordered: true,
          items: [{ children: [{ type: 'paragraph', content: [{ type: 'text', text: 'one' }] }] }],
        },
      ],
      'md',
    ),
    '**A** - B  \n1\\. example\n\n---\n\n1. one',
  );
});

test('table cells preserve columns across inline code, text and breaks', () => {
  const blocks = [
    {
      type: 'table',
      head: [
        { content: [{ type: 'code', code: 'a | b || c' }] },
        { content: [{ type: 'text', text: 'plain | text' }] },
      ],
      rows: [
        [
          {
            content: [
              { type: 'text', text: 'first' },
              { type: 'break' },
              { type: 'text', text: 'second' },
            ],
          },
          { content: [{ type: 'text', text: 'last' }] },
        ],
      ],
    },
  ] as Parameters<typeof projectBody>[0];
  assert.equal(
    projectBody(blocks, 'md'),
    '| `a \\| b \\|\\| c` | plain \\| text |\n| --- | --- |\n| first second | last |',
  );
  assert.equal(projectBody(blocks, 'txt'), 'a | b || c\tplain | text\nfirst second\tlast');
  assert.equal(literalText('$x$', 'md'), '\\$x\\$');
  assert.equal(literalText('$x$', 'txt'), '$x$');
});
