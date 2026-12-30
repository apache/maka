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
import {
  collapseNotificationPreview,
  formatNotificationPreview,
} from '../app/notificationPreview.ts';

test('formatNotificationPreview strips complete and truncated Markdown syntax', () => {
  assert.equal(
    formatNotificationPreview('**注意：#8533 合入后 main 的 native-windows'),
    '注意：#8533 合入后 main 的 native-windows',
  );
  assert.equal(formatNotificationPreview('已修复**注意：#8533 合入后'), '已修复注意：#8533 合入后');
  assert.equal(
    formatNotificationPreview(
      '## 总结\n- **已完成** `notifications.ts` 修复\n> 详见 [PR #8638](https://github.com/apache/maka/pull/8638)',
    ),
    '总结 • 已完成 notifications.ts 修复 详见 PR #8638',
  );
  assert.equal(
    formatNotificationPreview('查看 [设计文档](https://example.com/very/long'),
    '查看 设计文档',
  );
  assert.equal(
    formatNotificationPreview(
      'See [Rust](https://en.wikipedia.org/wiki/Rust_(programming_language))',
    ),
    'See Rust',
  );
  assert.equal(
    formatNotificationPreview(
      'See [Rust](https://en.wikipedia.org/wiki/Rust_(programming_language)/edit',
    ),
    'See Rust',
  );
  assert.equal(formatNotificationPreview('[![](https://img.png)](https://example.com)'), null);
  assert.equal(formatNotificationPreview('![](https://example.com/img.png'), null);
  assert.equal(formatNotificationPreview('查看 ![](https://example.com/img.png'), '查看');
  assert.equal(
    formatNotificationPreview('```ts const x = 1; // unclosed'),
    'const x = 1; // unclosed',
  );
  assert.equal(formatNotificationPreview('```c# var x = 1;'), 'var x = 1;');
  assert.equal(formatNotificationPreview('```ts:app.ts const x = 1;'), 'const x = 1;');
  assert.equal(formatNotificationPreview('```ts\nconst x = 1;\n```'), 'const x = 1;');
  assert.equal(
    formatNotificationPreview('```foo``` is a literal code span\n**bold** second line'),
    'foo is a literal code span bold second line',
  );
  assert.equal(formatNotificationPreview('> ## Heading\n> > Nested quote'), 'Heading Nested quote');
  assert.equal(
    formatNotificationPreview('***紧急*** 和 ~~旧方案 和 `未闭合代码'),
    '紧急 和 旧方案 和 未闭合代码',
  );
});

test('formatNotificationPreview stays linear on pathological unclosed links', () => {
  const start = performance.now();
  const a = formatNotificationPreview('[a](('.repeat(800), 40);
  const b = formatNotificationPreview('![a](x'.repeat(680), 40);
  const elapsed = performance.now() - start;
  assert.ok(a && b);
  assert.ok(elapsed < 250, `Expected linear-time parsing, took ${elapsed.toFixed(1)}ms`);
});

test('formatNotificationPreview preserves technical tokens, code spans, and identifiers', () => {
  assert.equal(
    formatNotificationPreview('Issue #8533: 2**8 + 2**10 = 1280, foo_bar_baz, a * b = c'),
    'Issue #8533: 2**8 + 2**10 = 1280, foo_bar_baz, a * b = c',
  );
  assert.equal(
    formatNotificationPreview('Use `**kwargs` and `fn[T](x)` in `__init__.py`'),
    'Use **kwargs and fn[T](x) in __init__.py',
  );
  assert.equal(
    formatNotificationPreview('Call mcp__a__b in __init__.py with _private and char* ptr'),
    'Call mcp__a__b in __init__.py with _private and char* ptr',
  );
});

test('formatNotificationPreview collapses empty, markup-only, and non-positive limits to null', () => {
  assert.equal(formatNotificationPreview(''), null);
  assert.equal(formatNotificationPreview('   **  **  '), null);
  assert.equal(formatNotificationPreview('**'), null);
  assert.equal(formatNotificationPreview('***'), null);
  assert.equal(formatNotificationPreview('---'), null);
  assert.equal(formatNotificationPreview('##'), null);
  assert.equal(formatNotificationPreview(null), null);
  assert.equal(formatNotificationPreview('hello', 0), null);
  assert.equal(formatNotificationPreview('hello', -5), null);
});

test('formatNotificationPreview truncates cleanly on Unicode codepoint boundaries', () => {
  const long = `**${'你好世界'.repeat(50)}**`;
  const result = formatNotificationPreview(long, 20);
  assert.ok(result);
  assert.equal([...result].length, 20);
  assert.ok(result.endsWith('…'));
  assert.ok(!result.includes('*'));

  const emojis = formatNotificationPreview('🎉'.repeat(10), 5);
  assert.equal(emojis, '🎉🎉🎉🎉…');
  assert.equal(formatNotificationPreview('hello', 1), '…');
});

test('collapseNotificationPreview keeps technical syntax untouched', () => {
  assert.equal(
    collapseNotificationPreview('  rg   "**/*.ts"   src/__init__.py  '),
    'rg "**/*.ts" src/__init__.py',
  );
  assert.equal(collapseNotificationPreview('mcp__github__list_issues'), 'mcp__github__list_issues');
  assert.equal(collapseNotificationPreview('   '), null);
  assert.equal(collapseNotificationPreview('abc', 0), null);
});
