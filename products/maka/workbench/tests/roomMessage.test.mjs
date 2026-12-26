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
import { readFileSync } from 'node:fs';
import { DatabaseSync } from 'node:sqlite';
import test from 'node:test';
import { markdownToPlainText } from '../app/messageExport.ts';
import { buildPdfQuote } from '../app/stageFileQuote.ts';
import { renderMarkdownToHtml } from '../../../../plugins/shared/markdownHtml.ts';
import {
  appendRoomPrompt,
  buildRoomMentionChoices,
  extractInlineMentionIds,
  extractInlineRoleMentions,
  formatGuestAgentName,
  formatGuestMemberLabel,
  formatRoomLatency,
  formatInlineMention,
  MAX_ROOM_INVITE_USES,
  parseRoomInviteMaxUses,
  formatInlineRoleMention,
  formatRoomPreviewText,
  formatRoomQuote,
  isGroupContinuation,
  isHumanRoomMember,
  resolveRoomTimelineInitialSurface,
  roomInlineSegments,
  roomOwnerLabel,
} from '../app/roomMessage.ts';

const REMOTE_ROOT = 'a'.repeat(64);
const REMOTE_SESSION = `maka://root/${REMOTE_ROOT}/session/remote_1`;

test('Room renders one quote heading and keeps recipient links inert only inside the quote', () => {
  const text =
    '  "原文" [附件]\n\n[@Agent](maka://session/s1)\n' +
    `[@Remote](${REMOTE_SESSION})\n[\\@Escaped](maka://session/s2)\n[@Reviewer](maka://role/reviewer) `;
  const quote = { label: 'Agreement.docx', text, note: '[@Editor](maka://session/s3)' };
  const block = formatRoomQuote(quote);
  assert.equal(
    block,
    [
      '> **Agreement.docx**',
      '>   "原文" [附件]',
      '> ',
      '> \\u005b@Agent](maka://session/s1)',
      `> \\u005b@Remote](${REMOTE_SESSION})`,
      '> \\u005b\\@Escaped](maka://session/s2)',
      '> \\u005b@Reviewer](maka://role/reviewer) ',
      '',
      quote.note,
    ].join('\n'),
  );
  assert.equal(quote.text, text);
  assert.deepEqual(extractInlineMentionIds(block), ['s3']);
  assert.deepEqual(extractInlineRoleMentions(block), []);
  assert.equal(
    formatRoomQuote({ label: '[@A](maka://session/s1)', text: 'line' }),
    '> **`\\u005b@A](maka://session/s1)`**\n> line',
  );
});

test('adding a Room quote preserves the draft and supplies only missing line breaks', () => {
  const block = formatRoomQuote({ label: 'Terms.docx', text: 'Notice within 30 days.' });
  const code = '    print(42)\n    print(24)  ';
  assert.equal(appendRoomPrompt('', block), block);
  assert.equal(appendRoomPrompt(' \t ', block), block);
  for (const ending of ['', '\n', '\n\n']) {
    assert.equal(appendRoomPrompt(code + ending, block), code + '\n\n' + block);
  }
  for (const ending of ['\n\n\n', '\r\n\r\n']) {
    assert.equal(appendRoomPrompt(code + ending, block), code + ending + block);
  }
});

test('Stage quote labels keep literal Markdown punctuation in Room and exports', () => {
  const labels = [
    'Q4/_signed_/Terms.pdf · Page 2',
    'Q4/*draft*/Terms.pdf · Page 2',
    'Q4/`signed`/Terms.pdf · Page 2',
    'Q4/$var$/Terms.pdf · Page 2',
    'Q4/~old~/Terms.pdf · Page 2',
    'Q4/[draft](v2).pdf · Page 2',
    'cost$$.pdf · Page 2',
    'Q4$&.pdf · Page 2',
  ];
  for (const label of labels) {
    const block = formatRoomQuote({ label, text: 'Notice within 30 days.' });
    assert.equal(markdownToPlainText(block).split('\n')[0], label);
    const html = renderMarkdownToHtml(block);
    assert.ok(html.includes(`<strong><code>${label.replaceAll('&', '&amp;')}</code></strong>`));
    assert.ok(!html.includes('<a href="v2"'));
    assert.ok(formatRoomPreviewText(block).includes(label));
  }
  assert.equal(
    formatRoomQuote({ label: 'Q4/_signed_/Terms.pdf · Page 2', text: 'line' }),
    '> **`Q4/_signed_/Terms.pdf · Page 2`**\n> line',
  );
});

test('Room previews keep literal Stage filenames after search folds the draft onto one line', () => {
  const quote = buildPdfQuote('audit[draft](v2).pdf', 'Page 2', '[read](guide.md)');
  const draft = `Take a look\n\n${formatRoomQuote(quote)}`;
  const expected = 'Take a look > **audit[draft](v2).pdf · Page 2** > read';
  assert.equal(formatRoomPreviewText(draft), expected);
  const snippet = draft.replace(/\s+/g, ' ');
  assert.equal(formatRoomPreviewText(snippet), expected);
  assert.ok(formatRoomPreviewText('…' + snippet.slice(snippet.indexOf('`'))).includes(quote.label));
});

test('Quote labels with plain underscores stay searchable and previews show the original name', () => {
  const label = 'Q4_report.pdf · Page 2';
  const block = formatRoomQuote({ label, text: 'Notice within 30 days.' });
  assert.equal(block.split('\n')[0], `> **${label}**`);
  assert.ok(formatRoomPreviewText(block).includes(label));
  assert.equal(markdownToPlainText(block).split('\n')[0], label);

  const quoted = formatRoomQuote({ label: 'Q4/_signed_/Terms.pdf · Page 2', text: 'line' });
  const preview = formatRoomPreviewText(quoted);
  assert.ok(preview.includes('Q4/_signed_/Terms.pdf · Page 2'));
  assert.ok(!preview.includes('`'));
});

test('Room previews decode only generated quote labels and keep ordinary backslashes', () => {
  const ordinary = 'Regex: `a\\.b` and path: `C:\\\\_draft\\\\a.txt`';
  assert.equal(formatRoomPreviewText(ordinary), ordinary);
  const quote = formatRoomQuote({ label: 'Q4/_signed_/Terms.pdf · Page 2', text: 'line' });
  const preview = formatRoomPreviewText(`${quote}\n\n${ordinary}`);
  assert.ok(preview.includes('Q4/_signed_/Terms.pdf · Page 2'));
  assert.ok(preview.includes(ordinary));
});

test('Room previews shorten links after backslash pairs and preserve escaped link syntax', () => {
  const link = '[manual](guide.md)';
  const text = [0, 1, 2, 3, 4].map((count) => '\\'.repeat(count) + link).join(' ');
  assert.equal(
    formatRoomPreviewText(text),
    ['manual', link, '\\manual', '\\' + link, '\\\\manual'].join(' '),
  );
  const code = '`\\\\[manual](guide.md)`';
  assert.equal(formatRoomPreviewText(code + ' ' + link), code + ' manual');
});

test('Stage quote labels remain searchable by original filename in Room FTS', () => {
  const db = new DatabaseSync(':memory:');
  db.exec(`
    CREATE TABLE session_control (id TEXT PRIMARY KEY);
    INSERT INTO session_control(id) VALUES ('room');
    CREATE TABLE agent_catalog_revision (
      singleton INTEGER PRIMARY KEY CHECK(singleton=1),
      revision INTEGER NOT NULL DEFAULT 0
    ) WITHOUT ROWID;
    INSERT INTO agent_catalog_revision(singleton, revision) VALUES (1, 0);
  `);
  db.exec(
    readFileSync(
      new URL('../../../../plugins/agent/state/migrations/0040_rooms.sql', import.meta.url),
      'utf8',
    ),
  );
  db.exec(
    readFileSync(
      new URL('../../../../plugins/agent/state/migrations/0052_room_overhaul.sql', import.meta.url),
      'utf8',
    ),
  );
  db.exec("INSERT INTO agent_rooms(owner, session) VALUES ('owner', 'room')");
  const insert = db.prepare(
    "INSERT INTO agent_room_messages(owner, session, sequence, message, at, body_json) VALUES ('owner', 'room', ?, ?, ?, ?)",
  );
  const search = db.prepare(
    `SELECT m.body_json
     FROM agent_room_search s
     JOIN agent_room_search_docs d ON d.doc_id=s.rowid
     JOIN agent_room_messages m ON m.owner=d.owner AND m.session=d.session AND m.message=d.message
     WHERE d.owner='owner' AND d.session='room' AND m.deleted_at IS NULL AND agent_room_search MATCH ?
     ORDER BY m.sequence DESC LIMIT 10`,
  );
  const names = ['报价_草稿.pdf', 'Q4__report.pdf', '_signed_.pdf', 'audit[draft](v2).pdf'];
  names.forEach((name, index) => {
    const label = `${name} · Page 2`;
    const block = formatRoomQuote({ label, text: 'Notice within 30 days.' });
    insert.run(
      index + 1,
      `msg-${index}`,
      Date.now() + index,
      JSON.stringify({ content: { text: block } }),
    );
    assert.equal(search.all(`"${name.replaceAll('"', '""')}"`).length, 1, name);
    const html = renderMarkdownToHtml(block);
    assert.ok(html.includes(`<strong><code>${label}</code></strong>`), name);
    assert.ok(formatRoomPreviewText(block).includes(label), name);
  });
  db.close();
});

test('roomInlineSegments splits single-line plain text and inline mention tokens', () => {
  assert.deepEqual(roomInlineSegments(''), []);
  assert.deepEqual(roomInlineSegments('hello world'), [{ kind: 'text', text: 'hello world' }]);

  const localToken = formatInlineMention('sess_1', 'Agent [1] \\ core', 'agent').trimEnd();
  const roomToken = formatInlineMention('room_1', 'Design', 'room').trimEnd();
  const remoteToken = formatInlineMention(REMOTE_SESSION, 'Remote Agent', 'agent').trimEnd();
  const roleToken = formatInlineRoleMention('code-reviewer', 'Reviewer').trimEnd();

  assert.deepEqual(
    roomInlineSegments(`${localToken} check ${roomToken} with ${remoteToken} and ${roleToken}`),
    [
      { kind: 'mention', label: '@Agent [1] \\ core', target: 'maka://session/sess_1' },
      { kind: 'text', text: ' check ' },
      { kind: 'mention', label: '#Design', target: 'maka://session/room_1' },
      { kind: 'text', text: ' with ' },
      { kind: 'mention', label: '@Remote Agent', target: REMOTE_SESSION },
      { kind: 'text', text: ' and ' },
      { kind: 'mention', label: '@Reviewer', target: 'maka://role/code-reviewer' },
    ],
  );
});

test('roomInlineSegments keeps mid-line list/operator punctuation inline after a mention', () => {
  const token = '[@Agent](maka://session/s1)';
  for (const suffix of [' +1', ' - check this', ' 1. check this', ' 2) ok', ' = done']) {
    assert.deepEqual(roomInlineSegments(`${token}${suffix}`), [
      { kind: 'mention', label: '@Agent', target: 'maka://session/s1' },
      { kind: 'text', text: suffix },
    ]);
  }
});

test('roomInlineSegments keeps standalone exclamation marks inline while falling back for image syntax', () => {
  for (const text of ['开!', 'ok!', 'Hello!']) {
    assert.deepEqual(roomInlineSegments(text), [{ kind: 'text', text }]);
  }
  assert.deepEqual(roomInlineSegments('[@Agent](maka://session/s1) Hello!'), [
    { kind: 'mention', label: '@Agent', target: 'maka://session/s1' },
    { kind: 'text', text: ' Hello!' },
  ]);
  assert.equal(roomInlineSegments('![@Agent](maka://session/s1)'), null);
});

test('roomInlineSegments falls back to Markdown for multi-line, block-start, inline Markdown, or invalid tokens', () => {
  const fallbackCases = [
    '[@Agent](maka://session/s1)\nsecond line',
    '- [@Agent](maka://session/s1)',
    '1. [@Agent](maka://session/s1)',
    '    [@Agent](maka://session/s1)',
    '\t[@Agent](maka://session/s1)',
    '\\[@Agent](maka://session/s1)',
    '![@Agent](maka://session/s1)',
    '[@Agent](maka://session/s1) **bold**',
    '[@Agent](maka://session/s1) check https://example.com',
    '[@Agent](maka://role/UpperCase)',
    '[#Role](maka://role/code-reviewer)',
  ];
  for (const sample of fallbackCases) {
    assert.equal(roomInlineSegments(sample), null, `expected null for ${JSON.stringify(sample)}`);
  }
});

test('extractInlineMentionIds and extractInlineRoleMentions match shared inline token patterns outside blockquotes', () => {
  const body = [
    '> [@Quoted](maka://session/quoted_1) [@QuotedRole](maka://role/quoted-role)',
    `[@Local](maka://session/s1) [@Remote](${REMOTE_SESSION}) [@Reviewer](maka://role/code-reviewer)`,
  ].join('\n');

  assert.deepEqual(extractInlineMentionIds(body), ['s1', REMOTE_SESSION]);
  assert.deepEqual(extractInlineRoleMentions(body), ['code-reviewer']);
});

test('isGroupContinuation respects explicit timeZone across UTC midnight', () => {
  const prev = { id: 'm1', at: Date.UTC(2026, 11, 11, 23, 58), author: { kind: 'human' } };
  const curr = { id: 'm2', at: Date.UTC(2026, 11, 12, 0, 1), author: { kind: 'human' } };
  assert.equal(isGroupContinuation(prev, curr, 'UTC'), false);
  assert.equal(isGroupContinuation(prev, curr, 'America/New_York'), true);
});

test('PDF filenames and excerpts cannot add Room recipients', () => {
  const text =
    '[@Room reviewer](maka://session/s1)\n[@Remote](' +
    REMOTE_SESSION +
    ')\n[@Reviewer](maka://role/reviewer)';
  const quote = buildPdfQuote('[@A](maka://session/s2).pdf', 'Page 2', text);
  const block = formatRoomQuote(quote);
  assert.equal(quote.text, text);
  assert.equal(
    block,
    '> **`\\u005b@A](maka://session/s2).pdf · Page 2`**\n> ' +
      text.replaceAll('[', '\\u005b').replaceAll('\n', '\n> '),
  );
  const message = block + '\n\n[@Chosen](maka://session/s3)';
  assert.deepEqual(extractInlineMentionIds(message), ['s3']);
  assert.deepEqual(extractInlineRoleMentions(message), []);
});

test('formatRoomLatency formats sub-millisecond and rounded millisecond RTTs cleanly', () => {
  assert.equal(formatRoomLatency(0), '<1 ms');
  assert.equal(formatRoomLatency(0.4), '<1 ms');
  assert.equal(formatRoomLatency(0.6), '1 ms');
  assert.equal(formatRoomLatency(42), '42 ms');
});

test('formatGuestAgentName and formatGuestMemberLabel disambiguate duplicate guest Bakas by owner', () => {
  assert.equal(formatGuestAgentName('Baka', 'Alice', 'Guest agent'), 'Baka · Alice');
  assert.equal(formatGuestAgentName('Baka', '  ', 'Guest agent'), 'Baka · Guest agent');
  assert.equal(formatGuestAgentName('Baka', undefined, 'Guest agent'), 'Baka · Guest agent');
  // Avoid "Alice · Alice" self-duplication (with or without fallback label).
  assert.equal(formatGuestAgentName('Alice', 'Alice', 'Guest agent'), 'Alice · Guest agent');
  assert.equal(formatGuestAgentName('Alice', 'alice', 'Guest agent'), 'Alice · Guest agent');
  assert.equal(formatGuestAgentName('Alice', 'alice'), 'Alice');
  assert.equal(formatGuestAgentName('Baka', undefined), 'Baka');

  const membersById = new Map([
    ['guest_human_m1', { title: 'Alice' }],
    ['guest_agent_m1', { title: 'Baka', ownerName: 'Alice' }],
    ['guest_human_m2', { title: 'Bob' }],
    // Simulate legacy Home response omitting ownerName on guest_agent: falls back to paired guest_human.
    ['guest_agent_m2', { title: 'Baka' }],
    ['guest_agent_m3', { title: 'Baka' }],
  ]);
  const labels = { guest: 'Guest', guestAgent: 'Guest agent' };
  assert.equal(formatGuestMemberLabel('guest_agent_m1', membersById, labels), 'Baka · Alice');
  assert.equal(formatGuestMemberLabel('guest_agent_m2', membersById, labels), 'Baka · Bob');
  assert.equal(formatGuestMemberLabel('guest_agent_m3', membersById, labels), 'Baka · Guest agent');
  assert.equal(formatGuestMemberLabel('guest_human_m1', membersById, labels), 'Alice · Guest');
});

test('buildRoomMentionChoices filters duplicate guest Bakas by owner name', () => {
  const members = [
    {
      sessionId: 'guest_human_m1',
      title: 'Alice',
      workspacePath: '',
      activity: 'idle',
      pendingInteractions: 0,
      archived: false,
      unavailable: false,
    },
    {
      sessionId: 'guest_agent_m1',
      title: 'Baka',
      ownerName: 'Alice',
      workspacePath: '',
      activity: 'idle',
      pendingInteractions: 0,
      archived: false,
      unavailable: false,
    },
    {
      sessionId: 'guest_human_m2',
      title: 'Bob',
      workspacePath: '',
      activity: 'idle',
      pendingInteractions: 0,
      archived: false,
      unavailable: false,
    },
    {
      sessionId: 'guest_agent_m2',
      title: 'Baka',
      ownerName: 'Bob',
      workspacePath: '',
      activity: 'idle',
      pendingInteractions: 0,
      archived: false,
      unavailable: false,
    },
  ];
  const byOwner = buildRoomMentionChoices({
    roomId: 's_room',
    members,
    sessions: [],
    alreadyMentioned: new Set(),
    query: 'bob',
    allLabel: 'All room members',
    allKeywords: ['all'],
  });
  assert.deepEqual(
    byOwner.map((entry) => [entry.id, entry.title]),
    [
      ['guest_human_m2', 'Bob'],
      ['guest_agent_m2', 'Baka · Bob'],
    ],
  );

  const byBot = buildRoomMentionChoices({
    roomId: 's_room',
    members,
    sessions: [],
    alreadyMentioned: new Set(),
    query: 'baka',
    allLabel: 'All room members',
    allKeywords: ['all'],
  });
  assert.deepEqual(
    byBot.map((entry) => [entry.id, entry.title]),
    [
      ['guest_agent_m1', 'Baka · Alice'],
      ['guest_agent_m2', 'Baka · Bob'],
    ],
  );
});

test('roomOwnerLabel uses custom owner room nickname and falls back cleanly for legacy/default Human', () => {
  assert.equal(roomOwnerLabel('Captain Wang', 'Mac Studio'), 'Captain Wang');
  assert.equal(roomOwnerLabel('  Captain Wang  ', 'Mac Studio'), 'Captain Wang');
  assert.equal(roomOwnerLabel('Human', 'Mac Studio'), 'Mac Studio');
  assert.equal(roomOwnerLabel('   ', 'Mac Studio'), 'Mac Studio');
  assert.equal(roomOwnerLabel(null, 'Mac Studio'), 'Mac Studio');
  assert.equal(roomOwnerLabel(undefined, 'Room owner'), 'Room owner');
});

test('buildRoomMentionChoices resolves owner custom room nickname for Guest mentions', () => {
  const members = [
    {
      sessionId: 'human',
      title: 'Captain Wang',
      workspacePath: '',
      activity: 'idle',
      pendingInteractions: 0,
      archived: false,
      unavailable: false,
    },
    {
      sessionId: 'agent_1',
      title: 'Architect Baka',
      workspacePath: '',
      activity: 'idle',
      pendingInteractions: 0,
      archived: false,
      unavailable: false,
    },
  ];
  const choices = buildRoomMentionChoices({
    roomId: 'maka://root/abc/session/s_room',
    members,
    name: (id) =>
      id === 'human'
        ? roomOwnerLabel(members[0].title, 'Mac Studio')
        : 'Architect Baka · Mac Studio',
    sessions: [],
    alreadyMentioned: new Set(),
    query: 'captain',
    allLabel: 'All room members',
    allKeywords: ['all'],
  });
  assert.deepEqual(
    choices.map((entry) => [entry.id, entry.title]),
    [['human', 'Captain Wang']],
  );
});

test('resolveRoomTimelineInitialSurface preserves failure across auto-reconnect until ready', () => {
  assert.deepEqual(
    resolveRoomTimelineInitialSurface({
      ready: false,
      showLoading: false,
      connecting: true,
      error: '',
      updatingApp: false,
    }),
    { kind: 'none' },
  );

  assert.deepEqual(
    resolveRoomTimelineInitialSurface({
      ready: false,
      showLoading: true,
      connecting: true,
      error: '',
      updatingApp: false,
    }),
    { kind: 'loading' },
  );

  assert.deepEqual(
    resolveRoomTimelineInitialSurface({
      ready: false,
      showLoading: false,
      connecting: false,
      error: 'room connection timed out after 15s',
      updatingApp: false,
    }),
    {
      kind: 'error',
      message: 'room connection timed out after 15s',
      reconnecting: false,
    },
  );

  assert.deepEqual(
    resolveRoomTimelineInitialSurface({
      ready: false,
      showLoading: true,
      connecting: true,
      error: 'room connection timed out after 15s',
      updatingApp: false,
    }),
    {
      kind: 'error',
      message: 'room connection timed out after 15s',
      reconnecting: true,
    },
  );

  assert.deepEqual(
    resolveRoomTimelineInitialSurface({
      ready: false,
      showLoading: true,
      connecting: true,
      error: 'room connection timed out after 15s',
      updatingApp: true,
    }),
    { kind: 'loading' },
  );

  assert.deepEqual(
    resolveRoomTimelineInitialSurface({
      ready: true,
      showLoading: false,
      connecting: false,
      error: 'room connection timed out after 15s',
      updatingApp: false,
    }),
    { kind: 'none' },
  );
});

test('parseRoomInviteMaxUses enforces positive integers within shared max bound', () => {
  assert.deepEqual(parseRoomInviteMaxUses(''), { ok: false, reason: 'empty' });
  assert.deepEqual(parseRoomInviteMaxUses('   '), { ok: false, reason: 'empty' });
  assert.deepEqual(parseRoomInviteMaxUses('0'), { ok: false, reason: 'invalid' });
  assert.deepEqual(parseRoomInviteMaxUses('-3'), { ok: false, reason: 'invalid' });
  assert.deepEqual(parseRoomInviteMaxUses('2.5'), { ok: false, reason: 'invalid' });
  assert.deepEqual(parseRoomInviteMaxUses('10x'), { ok: false, reason: 'invalid' });
  assert.deepEqual(parseRoomInviteMaxUses('1'), { ok: true, value: 1 });
  assert.deepEqual(parseRoomInviteMaxUses(' 20 '), { ok: true, value: 20 });
  assert.deepEqual(parseRoomInviteMaxUses(String(MAX_ROOM_INVITE_USES)), {
    ok: true,
    value: MAX_ROOM_INVITE_USES,
  });
  assert.deepEqual(parseRoomInviteMaxUses(String(MAX_ROOM_INVITE_USES + 1)), {
    ok: false,
    reason: 'too_large',
  });
});

test('isHumanRoomMember distinguishes owner and guest humans from local and guest agents', () => {
  assert.equal(isHumanRoomMember({ sessionId: 'human' }), true);
  assert.equal(isHumanRoomMember({ sessionId: 'guest_human_m123' }), true);
  assert.equal(isHumanRoomMember({ sessionId: 'guest_agent_m123' }), false);
  assert.equal(isHumanRoomMember({ sessionId: 's_agent_1' }), false);
});
