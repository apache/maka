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
  buildMessageExportHtml,
  buildSuggestedExportTitle,
  exportMessageFromBotMessage,
  exportMessageFromHistoryRow,
  exportMessageFromRoomMessage,
  formatMessagesAsMarkdown,
  formatMessagesAsPlainText,
  markdownToPlainText,
} from '../app/messageExport.ts';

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
    { botLabel: 'Maka', conversationTitle: 'Daily Digest' },
  );
  assert.equal(fromBot.role, 'bot');
  assert.equal(fromBot.author, 'Maka');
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

test('buildSuggestedExportTitle prefers conversation title then first plain line then fallback', () => {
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
});

test('buildMessageExportHtml escapes XSS payloads, strips unsafe schemes, and renders light/dark cards', () => {
  const malicious = [
    {
      role: 'user',
      author: '<b>Mallory</b>',
      modelName: '<script>alert(1)</script>',
      timestamp: SAMPLE_TS,
      markdown: [
        '<script>alert("xss")</script>',
        'Click [bad](javascript:alert(1)) or [ok](https://example.com?a=1&b=2).',
        '![badimg](javascript:alert(2))',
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
  assert.ok(lightHtml.includes("default-src 'none'"));
  assert.ok(!lightHtml.includes('<script>alert'));
  assert.ok(!lightHtml.includes('javascript:alert'));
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
