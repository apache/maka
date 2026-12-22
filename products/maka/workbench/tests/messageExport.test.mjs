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
  sanitizeExportHref,
  sanitizeExportImgSrc,
} from '../../../../plugins/shared/markdownHtml.ts';
import {
  exportImagePalette,
  exportMermaidTheme,
  parseExportImageTheme,
  resolveExportImageTheme,
} from '../app/exportImageTheme.ts';
import {
  buildMessageExportHtml,
  buildSuggestedExportTitle,
  exportMessageFromBotMessage,
  exportMessageFromHistoryRow,
  exportMessageFromRoomMessage,
  formatMessagesAsMarkdown,
  formatMessagesAsPlainText,
  hasExportableMessageContent,
  hasExportableMessages,
  markdownToPlainText,
  sanitizeDownloadFilename,
} from '../app/messageExport.ts';
import {
  botSelectionId,
  clearMessageExportSelection,
  countSelectedExportables,
  createInitialMessageExportSelection,
  enterMessageExportSelection,
  exitMessageExportSelection,
  exitMessageExportSelectionIfEpoch,
  historySelectionId,
  isBotMessageExportable,
  isHistoryRowExportable,
  isRoomMessageExportable,
  parseBotSelectionId,
  parseHistorySelectionId,
  selectOrderedExportables,
  toggleMessageExportSelection,
} from '../app/messageExportSelectionCore.ts';

const SAMPLE_TS = Date.UTC(2026, 11, 10, 9, 30, 0);

test('adapters map history rows, bot messages, and room messages into ExportMessage', () => {
  const fromHistory = exportMessageFromHistoryRow(
    {
      key: 'row-1',
      messageId: 'msg-1',
      role: 'assistant',
      text: 'truncated...',
      timestamp: SAMPLE_TS,
      model: { kind: 'native', requestedModelId: 'gemini-4', reportedModelId: 'Gemini 4 Neon' },
      attachments: [{ name: 'spec.pdf', mimeType: 'application/pdf', bytes: 2048 }],
    },
    {
      fullText: 'Full canonical answer',
      assistantLabel: 'Assistant',
      conversationTitle: 'Architecture Review',
    },
  );
  assert.equal(fromHistory.role, 'assistant');
  assert.equal(fromHistory.author, 'Assistant');
  assert.equal(fromHistory.markdown, 'Full canonical answer');
  assert.equal(fromHistory.modelName, 'Gemini 4 Neon');
  assert.equal(fromHistory.conversationTitle, 'Architecture Review');
  assert.equal(fromHistory.attachments?.length, 1);

  const fromBot = exportMessageFromBotMessage(
    {
      sequence: 7,
      messageId: 'bot-7',
      text: 'Scheduled check finished.',
      at: SAMPLE_TS,
    },
    { botLabel: 'Baka', conversationTitle: 'Daily Digest' },
  );
  assert.equal(fromBot.role, 'bot');
  assert.equal(fromBot.author, 'Baka');
  assert.equal(
    exportMessageFromBotMessage({
      sequence: 8,
      messageId: 'bot-8',
      text: 'Fallback label check.',
      at: SAMPLE_TS,
    }).author,
    'Baka',
  );
  assert.equal(fromBot.timestamp, SAMPLE_TS);
  assert.equal(fromBot.conversationTitle, 'Daily Digest');

  const fromRoomAgent = exportMessageFromRoomMessage(
    {
      id: 'rm-1',
      at: SAMPLE_TS,
      author: { kind: 'session', execution: { sessionId: 'sess-a' } },
      content: {
        text: '[@Reviewer](maka://session/sess-b) please check',
        attachments: [{ name: 'diagram.png', mimeType: 'image/png', bytes: 5120 }],
      },
    },
    {
      resolveSessionName: (id) => (id === 'sess-a' ? 'Planner' : id),
      roomTitle: 'Release Room',
    },
  );
  assert.equal(fromRoomAgent.role, 'assistant');
  assert.equal(fromRoomAgent.author, 'Planner');
  assert.equal(fromRoomAgent.conversationTitle, 'Release Room');
  assert.equal(fromRoomAgent.attachments?.[0]?.name, 'diagram.png');

  const fromRoomHuman = exportMessageFromRoomMessage(
    {
      id: 'rm-2',
      at: SAMPLE_TS,
      author: { kind: 'human' },
      content: { text: 'Looks good!', attachments: [] },
    },
    { humanLabel: 'You' },
  );
  assert.equal(fromRoomHuman.role, 'user');
  assert.equal(fromRoomHuman.author, 'You');
  assert.equal(fromRoomHuman.attachments, undefined);
});

test('formatMessagesAsMarkdown and formatMessagesAsPlainText handle single and multi-message arrays', () => {
  const messages = [
    {
      role: 'user',
      author: 'You',
      timestamp: SAMPLE_TS,
      markdown: 'Please summarize **Q4** goals.',
    },
    {
      role: 'assistant',
      author: 'Assistant',
      modelName: 'Gemini 4 Neon',
      timestamp: SAMPLE_TS + 60_000,
      markdown: [
        '## Summary',
        '',
        '- [x] Ship single-message export',
        '- [ ] Add multi-select export',
        '',
        '| Item | Status |',
        '| --- | --- |',
        '| PNG | Ready |',
        '',
        'See [docs](https://example.com/docs) and [@Alice](maka://session/s1).',
      ].join('\n'),
      attachments: [{ name: 'report.csv', mimeType: 'text/csv', bytes: 1536 }],
    },
  ];

  const md = formatMessagesAsMarkdown(messages, {
    conversationTitle: 'Export Plan',
    locale: 'en-US',
    timeZone: 'UTC',
  });
  assert.match(md, /^# Export Plan\n\n/);
  assert.match(md, /\*\*You\*\*/);
  assert.match(md, /\*\*Assistant\*\* · Gemini 4 Neon/);
  assert.match(md, /\n\n---\n\n/);
  assert.match(md, /report\.csv \(text\/csv, 1\.5 KB\)/);

  const txt = formatMessagesAsPlainText(messages, {
    conversationTitle: 'Export Plan',
    locale: 'en-US',
    timeZone: 'UTC',
  });
  assert.ok(txt.startsWith('Export Plan\n\n'));
  assert.ok(txt.includes('Please summarize Q4 goals.'));
  assert.ok(txt.includes('[x] Ship single-message export'));
  assert.ok(txt.includes('Item\tStatus'));
  assert.ok(txt.includes('PNG\tReady'));
  assert.ok(txt.includes('docs (https://example.com/docs)'));
  assert.ok(txt.includes('@Alice'));
  assert.ok(!txt.includes('maka://session/s1'));
  assert.ok(txt.includes('----------------------------------------'));
  assert.equal(formatMessagesAsMarkdown([]), '');
  assert.equal(formatMessagesAsPlainText([]), '');
});

test('exports preserve operators and identifiers alongside strong emphasis', () => {
  const text = 'x ** 2 + y ** 2 = **r²** and 文件__name__2 = __key__';
  const messages = [exportMessageFromHistoryRow({ key: 'row-1', role: 'assistant', text })];
  assert.equal(markdownToPlainText(text), 'x ** 2 + y ** 2 = r² and 文件__name__2 = key');
  const html = buildMessageExportHtml(messages).replaceAll('&#42;', '*').replaceAll('&#95;', '_');
  assert.ok(
    html.includes('x ** 2 + y ** 2 = <strong>r²</strong> and 文件__name__2 = <strong>key</strong>'),
  );
});

test('plain text preserves adjacent bold text and avoids duplicating a link URL', () => {
  const url = 'https://example.org/file__name__id';
  assert.equal(markdownToPlainText('__Work__[bench](local.md)'), 'Workbench');
  assert.equal(markdownToPlainText(`[${url}](${url})`), url);
  assert.equal(
    markdownToPlainText('[https://example.org/a\\_b](https://example.org/a\\_b)'),
    'https://example.org/a_b',
  );
});

test('plain text closes bold text before a link or image label', () => {
  const url = 'https://example.org/api';
  assert.equal(markdownToPlainText(`**Related (**[API](${url}))`), `Related (API (${url}))`);
  assert.equal(markdownToPlainText('__See (__![logo](logo.png))'), 'See (logo)');
  assert.equal(
    markdownToPlainText('__Open app_config (__![icon](img.png))'),
    'Open app_config (icon)',
  );
  assert.equal(
    markdownToPlainText(`关联：**参考 [v2](manual) (**[API](${url}))`),
    `关联：参考 v2 (API (${url}))`,
  );
  assert.equal(markdownToPlainText('**[**API**](api.md) and **CLI****'), 'API and CLI');
});

test('strong markers around links keep literal labels, paths and URL characters', () => {
  const url = 'https://example.org/__docs';
  assert.equal(
    markdownToPlainText(`[__](${url}) and (__[guide](local.md)__)`),
    `__ (${url}) and (guide)`,
  );
  assert.equal(markdownToPlainText('Check **/*.md (**[docs](local.md)**)'), 'Check **/*.md (docs)');
  assert.equal(markdownToPlainText('Read (**[**API**](local.md)**)'), 'Read (API)');
});

test('strong markers in a link label cannot consume the destination', () => {
  const url = 'https://example.org/__docs';
  const text = `See [__dirname and file__name: __important__](${url}).`;
  assert.equal(markdownToPlainText(text), `See __dirname and file__name: important (${url}).`);
  const messages = [exportMessageFromHistoryRow({ key: 'row-1', role: 'assistant', text })];
  const html = buildMessageExportHtml(messages).replaceAll('&#95;', '_');
  assert.ok(
    html.includes(`<a href="${url}">__dirname and file__name: <strong>important</strong></a>`),
  );
});

test('plain text keeps formatting characters in exported link and image URLs', () => {
  const url = 'https://example.org/file__name/**/a_b_c/~~old~~';
  assert.equal(markdownToPlainText(`[**docs**](${url})`), `docs (${url})`);
  assert.equal(markdownToPlainText(`[${url}](${url})`), url);
  assert.equal(markdownToPlainText(`![](${url})`), url);
});

test('unmatched markers leave later bold words intact without losing paired markers', () => {
  assert.equal(
    markdownToPlainText('Check x ** 2 and **/*.md in **docs**'),
    'Check x ** 2 and **/*.md in docs',
  );
  assert.equal(markdownToPlainText('__Review the __API__ docs__'), 'Review the API docs');
  assert.equal(markdownToPlainText('Type **(**, then **x**.'), 'Type (, then x.');
  assert.equal(
    markdownToPlainText('Use (__dirname and __filename) in __Node__'),
    'Use (__dirname and __filename) in Node',
  );
});

test('exports preserve spaced asterisks alongside emphasis', () => {
  const text = 'Volume: 2 * 3 * 4 = *24*';
  const messages = [exportMessageFromHistoryRow({ key: 'row-1', role: 'assistant', text })];
  assert.ok(formatMessagesAsPlainText(messages).includes('Volume: 2 * 3 * 4 = 24'));
  assert.ok(buildMessageExportHtml(messages).includes('Volume: 2 * 3 * 4 = <em>24</em>'));
});

test('markdownToPlainText strips syntax while preserving code blocks and readable structure', () => {
  const input = [
    '# Heading',
    '',
    '> Quoted **text** with `inline()`',
    '',
    '```ts',
    'const x = 1 ** 2;',
    '```',
  ].join('\n');
  const plain = markdownToPlainText(input);
  assert.equal(
    plain,
    ['Heading', '', 'Quoted text with inline()', '', 'const x = 1 ** 2;'].join('\n'),
  );
});

test('buildSuggestedExportTitle and sanitizeDownloadFilename handle edge cases safely', () => {
  assert.equal(
    buildSuggestedExportTitle([{ role: 'user', author: 'You', markdown: '# Hello' }], 'My Thread'),
    'My Thread',
  );
  assert.equal(
    buildSuggestedExportTitle([
      { role: 'assistant', author: 'Assistant', markdown: '## **Release** Notes\nMore' },
    ]),
    'Release Notes',
  );
  assert.equal(
    buildSuggestedExportTitle([{ role: 'user', author: 'You', markdown: '   ' }]),
    'maka-message',
  );

  assert.equal(sanitizeDownloadFilename('a/b:c*d?e"f<g>h|i'), 'a-b-c-d-e-f-g-h-i');
  assert.equal(sanitizeDownloadFilename('CON'), 'maka-message');
  assert.equal(sanitizeDownloadFilename('nul.txt'), 'maka-message');
  assert.equal(sanitizeDownloadFilename('...'), 'maka-message');
  const dotAtBoundary = `${'a'.repeat(79)}.suffix`;
  assert.equal(sanitizeDownloadFilename(dotAtBoundary), 'a'.repeat(79));
});

test('hasExportableMessageContent and hasExportableMessages reject blank messages', () => {
  assert.equal(hasExportableMessageContent({ markdown: '   \n\t  ' }), false);
  assert.equal(hasExportableMessageContent({ markdown: '', attachments: [] }), false);
  assert.equal(hasExportableMessageContent({ markdown: 'Hello' }), true);
  assert.equal(
    hasExportableMessageContent({ markdown: '  ', attachments: [{ name: 'a.txt' }] }),
    true,
  );
  assert.equal(hasExportableMessages([{ markdown: '  ' }]), false);
  assert.equal(hasExportableMessages([{ markdown: '  ' }, { markdown: 'ok' }]), true);
});

test('sanitizeExportHref and sanitizeExportImgSrc block local paths, SSRF URLs, protocol-relative URLs, SVG data URIs, and control chars', () => {
  assert.equal(
    sanitizeExportHref('https://example.com/a?x=1&y=2'),
    'https://example.com/a?x=1&y=2',
  );
  assert.equal(sanitizeExportHref('//attacker.example/share'), null);
  assert.equal(sanitizeExportHref('/safe/path\u0007'), null);
  assert.equal(sanitizeExportHref('#section\u0000'), null);
  assert.equal(sanitizeExportHref('javascript:alert(1)'), null);

  assert.equal(sanitizeExportImgSrc('data:image/png;base64,AAAA'), 'data:image/png;base64,AAAA');
  assert.equal(sanitizeExportImgSrc('data:image/svg+xml;base64,PHN2Zz4='), null);
  assert.equal(
    sanitizeExportImgSrc('data:image/svg+xml;base64,PHN2Zz4=', { allowSvgDataUri: true }),
    'data:image/svg+xml;base64,PHN2Zz4=',
  );
  assert.equal(sanitizeExportImgSrc('https://attacker.example/pixel.png'), null);
  assert.equal(
    sanitizeExportImgSrc('https://example.org/banner.png', { allowHttp: true }),
    'https://example.org/banner.png',
  );
  assert.equal(sanitizeExportImgSrc('http://127.0.0.1:8080/internal.png'), null);
  assert.equal(sanitizeExportImgSrc('http://169.254.169.254/latest/meta-data/'), null);
  assert.equal(sanitizeExportImgSrc('/Users/victim/Desktop/secret.png'), null);
  assert.equal(sanitizeExportImgSrc('../../../../etc/passwd'), null);
  assert.equal(sanitizeExportImgSrc('//attacker.example/smb/leak.png'), null);
  assert.equal(sanitizeExportImgSrc('file:///etc/passwd'), null);
});

test('buildMessageExportHtml enforces strict data-only image CSP, blocks remote/local images, and renders light/dark cards', () => {
  const malicious = [
    {
      role: 'user',
      author: '<b>Mallory</b>',
      modelName: '<script>alert(1)</script>',
      timestamp: SAMPLE_TS,
      markdown: [
        '<script>alert("xss")</script>',
        'Click [bad](javascript:alert(1)), [proto](//attacker.example/x), or [ok](https://example.com?a=1&b=2).',
        '![tracking](https://attacker.example/pixel.png)',
        '![loopback](http://127.0.0.1:8080/secret.png)',
        '![metadata](http://169.254.169.254/latest/meta-data/)',
        '![local](/Users/victim/Desktop/secret.png)',
        '![smb](//attacker.example/share/leak.png)',
        '![svgxss](data:image/svg+xml;base64,PHN2Zz4=)',
        '![inline-ok](data:image/png;base64,AAAA)',
        '```ts"onclick="alert(1)',
        'const tag = "<img src=x onerror=alert(1)>";',
        '```',
        'Inline math $x^2 + y^2$ and diagram:',
        '```mermaid',
        'graph LR; A-->B;',
        '```',
      ].join('\n'),
      attachments: [{ name: '<img onerror=alert(3)>.png', bytes: 4096 }],
    },
    {
      role: 'assistant',
      author: 'Assistant',
      timestamp: SAMPLE_TS + 1000,
      markdown: '| Col A | Col B |\n| --- | --- |\n| 1 | 2 |',
    },
  ];

  const lightHtml = buildMessageExportHtml(malicious, {
    theme: 'light',
    conversationTitle: '<script>title</script>',
    locale: 'en-US',
    timeZone: 'UTC',
    renderMathSvg: (tex) => `<svg data-math="${tex.length}"></svg>`,
    renderMermaidSvg: () => '<svg data-diagram="ok"></svg>',
  });

  assert.ok(lightHtml.includes('data-theme="light"'));
  assert.ok(lightHtml.includes('id="export-root"'));
  assert.ok(
    lightHtml.includes("content=\"default-src 'none'; style-src 'unsafe-inline'; img-src data:;\""),
  );
  assert.ok(!lightHtml.includes('img-src data: https:'));
  assert.ok(!lightHtml.includes('<script>alert'));
  assert.ok(!lightHtml.includes('javascript:alert'));
  assert.ok(!lightHtml.includes('src="https://attacker.example'));
  assert.ok(!lightHtml.includes('src="http://127.0.0.1'));
  assert.ok(!lightHtml.includes('src="http://169.254.169.254'));
  assert.ok(!lightHtml.includes('src="/Users/victim'));
  assert.ok(!lightHtml.includes('src="//attacker.example'));
  assert.ok(!lightHtml.includes('src="data:image/svg+xml'));
  assert.ok(!lightHtml.includes('href="//attacker.example'));
  assert.ok(lightHtml.includes('src="data:image/png;base64,AAAA"'));
  assert.ok(lightHtml.includes('tracking'));
  assert.ok(lightHtml.includes('&lt;script&gt;title&lt;/script&gt;'));
  assert.ok(lightHtml.includes('&lt;b&gt;Mallory&lt;/b&gt;'));
  assert.ok(lightHtml.includes('href="https://example.com?a=1&amp;b=2"'));
  assert.ok(lightHtml.includes('<svg data-math='));
  assert.ok(lightHtml.includes('<svg data-diagram="ok"></svg>'));
  assert.ok(lightHtml.includes('<table><thead><tr><th>Col A</th><th>Col B</th></tr></thead>'));
  assert.equal((lightHtml.match(/<article class="msg /g) ?? []).length, 2);

  const darkHtml = buildMessageExportHtml(malicious, { theme: 'dark', timeZone: 'UTC' });
  assert.ok(darkHtml.includes('data-theme="dark"'));
  assert.ok(darkHtml.includes('color-scheme: dark'));
  assert.ok(darkHtml.includes('#161920'));
});

test('markdownToPlainText and buildSuggestedExportTitle preserve inline code identifiers and escapes', () => {
  const md = [
    'Use `__init__` with `a ** b ** c` and `fn[0](x)`.',
    'Keep `a\\_b` and `$& $1 $$` and `` `__repr__` `` verbatim.',
    'Wrap **bold `__init__` text** and [see `fn[0](x)`](https://example.com/docs).',
    'Escapes: \\*not italic\\*, \\[not a link\\](https://example.com), \\\\*italic*.',
  ].join('\n');

  const plain = markdownToPlainText(md);
  assert.equal(
    plain,
    [
      'Use __init__ with a ** b ** c and fn[0](x).',
      'Keep a\\_b and $& $1 $$ and `__repr__` verbatim.',
      'Wrap bold __init__ text and see fn[0](x) (https://example.com/docs).',
      'Escapes: *not italic*, [not a link](https://example.com), \\italic.',
    ].join('\n'),
  );

  assert.equal(
    buildSuggestedExportTitle([
      {
        role: 'assistant',
        author: 'Assistant',
        markdown: 'Fix `__init__` and `fn[0](x)` in `a ** b ** c`',
      },
    ]),
    'Fix __init__ and fn[0](x) in a ** b ** c',
  );
});

test('messageExportSelectionCore manages lifecycle transitions, discriminated union states, and epoch guards', () => {
  const initial = createInitialMessageExportSelection();
  assert.deepEqual(initial, { kind: 'idle' });

  assert.equal(toggleMessageExportSelection(initial, 'row:m1'), initial);
  assert.equal(exitMessageExportSelectionIfEpoch(initial, 1), initial);

  const entered = enterMessageExportSelection('row:m2', 1);
  assert.equal(entered.kind, 'selecting');
  assert.equal(entered.epoch, 1);
  assert.deepEqual([...entered.selectedIds], ['row:m2']);

  const enteredEmpty = enterMessageExportSelection('   ', 2);
  assert.equal(enteredEmpty.kind, 'selecting');
  assert.equal(enteredEmpty.epoch, 2);
  assert.equal(enteredEmpty.selectedIds.size, 0);

  const added = toggleMessageExportSelection(entered, 'row:m1');
  assert.equal(added.kind, 'selecting');
  assert.equal(added.epoch, 1);
  assert.deepEqual([...added.selectedIds], ['row:m2', 'row:m1']);

  const removed = toggleMessageExportSelection(added, 'row:m2');
  assert.equal(removed.kind, 'selecting');
  assert.deepEqual([...removed.selectedIds], ['row:m1']);

  const cleared = clearMessageExportSelection(removed);
  assert.equal(cleared.kind, 'selecting');
  assert.equal(cleared.epoch, 1);
  assert.equal(cleared.selectedIds.size, 0);
  assert.equal(clearMessageExportSelection(cleared), cleared);

  // Matching epoch exits cleanly.
  const exitedByEpoch = exitMessageExportSelectionIfEpoch(removed, 1);
  assert.deepEqual(exitedByEpoch, { kind: 'idle' });

  // Stale epoch from a prior export must not exit a newly entered selection session.
  const reentered = enterMessageExportSelection('row:m9', 2);
  const guarded = exitMessageExportSelectionIfEpoch(reentered, 1);
  assert.equal(guarded, reentered);
  assert.equal(guarded.kind, 'selecting');
  assert.deepEqual([...guarded.selectedIds], ['row:m9']);

  const exited = exitMessageExportSelection();
  assert.deepEqual(exited, { kind: 'idle' });
});

test('exportability predicates exclude blank, tool, streaming, sending, and deleted messages', () => {
  assert.equal(
    isHistoryRowExportable(
      { field: 'body', role: 'user', text: 'Hello' },
      { allowAssistant: false },
    ),
    true,
  );
  assert.equal(
    isHistoryRowExportable(
      { field: 'body', role: 'user', text: '   ', attachments: [{ name: 'a.png' }] },
      { allowAssistant: false },
    ),
    true,
  );
  assert.equal(
    isHistoryRowExportable(
      { field: 'body', role: 'user', text: '', totalBytes: 128 },
      { allowAssistant: false },
    ),
    true,
  );
  assert.equal(
    isHistoryRowExportable({ field: 'body', role: 'user', text: '   ' }, { allowAssistant: false }),
    false,
  );
  assert.equal(
    isHistoryRowExportable(
      { field: 'body', role: 'assistant', text: 'Streaming...' },
      { allowAssistant: false },
    ),
    false,
  );
  assert.equal(
    isHistoryRowExportable(
      { field: 'body', role: 'assistant', text: 'Final reply' },
      { allowAssistant: true },
    ),
    true,
  );
  assert.equal(
    isHistoryRowExportable(
      { field: 'thinking', role: 'assistant', text: 'Hidden thoughts' },
      { allowAssistant: true },
    ),
    false,
  );
  assert.equal(
    isHistoryRowExportable(
      { field: 'body', role: 'tool_result', text: 'Tool output' },
      { allowAssistant: true },
    ),
    false,
  );

  assert.equal(isBotMessageExportable({ text: 'Done' }), true);
  assert.equal(isBotMessageExportable({ text: ' \n\t ' }), false);

  assert.equal(isRoomMessageExportable({ content: { text: 'Hi' } }), true);
  assert.equal(
    isRoomMessageExportable({ content: { text: '', attachments: [{ name: 'doc.pdf' }] } }),
    true,
  );
  assert.equal(isRoomMessageExportable({ content: { text: '   ', attachments: [] } }), false);
  assert.equal(
    isRoomMessageExportable({ deletedAt: 1700000000, content: { text: 'Gone' } }),
    false,
  );
  assert.equal(isRoomMessageExportable({ content: { text: 'Sending' } }, { sending: true }), false);
});

test('selectOrderedExportables preserves chronological order regardless of selection click order and decouples from viewport', () => {
  const timeline = [
    { id: historySelectionId('1'), text: 'First user', exportable: true },
    { id: historySelectionId('2'), text: 'Tool step', exportable: false },
    { id: botSelectionId(1), text: 'First bot', exportable: true },
    { id: historySelectionId('3'), text: 'Second user', exportable: true },
    { id: botSelectionId(2), text: 'Deleted or empty', exportable: false },
    { id: historySelectionId('4'), text: 'Second assistant', exportable: true },
  ];

  assert.notEqual(historySelectionId('1'), botSelectionId(1));

  let state = enterMessageExportSelection(historySelectionId('4'));
  state = toggleMessageExportSelection(state, botSelectionId(1));
  state = toggleMessageExportSelection(state, historySelectionId('2'));
  state = toggleMessageExportSelection(state, historySelectionId('1'));

  assert.equal(state.kind, 'selecting');
  const ordered = selectOrderedExportables(
    timeline,
    state.selectedIds,
    (item) => item.id,
    (item) => item.exportable,
  );
  assert.deepEqual(
    ordered.map((item) => item.text),
    ['First user', 'First bot', 'Second assistant'],
  );
  assert.equal(
    countSelectedExportables(
      timeline,
      state.selectedIds,
      (item) => item.id,
      (item) => item.exportable,
    ),
    3,
  );
});

test('selection ID parsers and countSelectedExportables handle early-exit, deduplication, and empty inputs', () => {
  assert.equal(parseHistorySelectionId(historySelectionId('m42')), 'm42');
  assert.equal(parseHistorySelectionId('row:'), null);
  assert.equal(parseHistorySelectionId('bot:1'), null);

  assert.equal(parseBotSelectionId(botSelectionId(7)), 7);
  assert.equal(parseBotSelectionId('bot:'), null);
  assert.equal(parseBotSelectionId('bot:abc'), null);
  assert.equal(parseBotSelectionId('row:7'), null);

  let inspected = 0;
  const items = [
    { id: 'a', ok: true },
    { id: 'a', ok: true },
    { id: 'b', ok: false },
    { id: 'c', ok: true },
    { id: 'd', ok: true },
    { id: 'e', ok: true },
  ];
  const getId = (item) => {
    inspected += 1;
    return item.id;
  };

  assert.equal(
    countSelectedExportables(items, new Set(), getId, (item) => item.ok),
    0,
  );
  assert.equal(inspected, 0);

  assert.equal(
    countSelectedExportables(items, new Set(['a']), getId, (item) => item.ok),
    1,
  );
  assert.equal(inspected, 1);

  inspected = 0;
  assert.equal(
    countSelectedExportables(items, new Set(['a', 'c']), getId, (item) => item.ok),
    2,
  );
  assert.equal(inspected, 4);

  inspected = 0;
  assert.equal(
    countSelectedExportables(items, new Set(['a', 'b', 'c', 'd']), getId, (item) => item.ok),
    3,
  );
  assert.equal(inspected, 6);
});

test('buildMessageExportHtml renders multi-message header count, role layering, and escapes count label', () => {
  const messages = [
    { role: 'user', author: 'You', timestamp: SAMPLE_TS, markdown: 'Question one' },
    { role: 'bot', author: 'Maka', timestamp: SAMPLE_TS + 1000, markdown: 'Bot summary' },
    {
      role: 'assistant',
      author: 'Reviewer',
      timestamp: SAMPLE_TS + 2000,
      markdown: 'Detailed answer',
    },
  ];

  const html = buildMessageExportHtml(messages, {
    theme: 'dark',
    conversationTitle: 'Release Sync',
    messageCountLabel: '3 messages <b>ok</b>',
    timeZone: 'UTC',
  });

  assert.ok(html.includes('class="card card-multi"'));
  assert.ok(html.includes('class="card-head"'));
  assert.ok(html.includes('class="msg-count-pill">3 messages &lt;b&gt;ok&lt;/b&gt;</span>'));
  assert.ok(html.includes('<article class="msg role-user">'));
  assert.ok(html.includes('<article class="msg role-bot">'));
  assert.ok(html.includes('<article class="msg role-assistant">'));
  assert.equal((html.match(/<article class="msg /g) ?? []).length, 3);

  const singleHtml = buildMessageExportHtml([messages[0]], {
    theme: 'light',
    conversationTitle: 'Single Card',
  });
  assert.ok(singleHtml.includes('<main class="card">'));
  assert.ok(!singleHtml.includes('class="card card-multi"'));
  assert.ok(!singleHtml.includes('<span class="msg-count-pill">'));
});

test('exportImageTheme validates stored values, resolves the 3x2 theme matrix, and aligns card and Mermaid tokens', () => {
  for (const valid of ['follow', 'light', 'dark']) {
    assert.equal(parseExportImageTheme(valid), valid);
  }
  for (const invalid of [null, undefined, '', 'system', 'LIGHT', ' light ', 0, {}]) {
    assert.equal(parseExportImageTheme(invalid), 'follow');
  }

  for (const [pref, appIsDark, expected] of [
    ['follow', false, 'light'],
    ['follow', true, 'dark'],
    ['light', false, 'light'],
    ['light', true, 'light'],
    ['dark', false, 'dark'],
    ['dark', true, 'dark'],
  ]) {
    assert.equal(resolveExportImageTheme(pref, appIsDark), expected);
  }

  for (const theme of ['light', 'dark']) {
    const palette = exportImagePalette(theme);
    const mermaid = exportMermaidTheme(theme);
    assert.equal(mermaid.background, palette.cardBg);
    assert.equal(mermaid.text, palette.text);
    assert.equal(mermaid.muted, palette.muted);
    assert.equal(mermaid.secondary, palette.muted);
    assert.equal(mermaid.surface, palette.tableHeadBg);
    assert.equal(mermaid.line, palette.quoteBorder);
    assert.equal(mermaid.accent, palette.link);
  }
  assert.notEqual(exportImagePalette('light').cardBg, exportImagePalette('dark').cardBg);
});
