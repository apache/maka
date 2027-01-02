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
import { buildPdfQuote } from '../app/stageFileQuote.ts';
import {
  appendRoomPrompt,
  applyRoomWatchUpdate,
  buildRoomMentionChoices,
  canHydrateRoomTailFromCache,
  effectiveRoomDeliveryTargets,
  estimateRoomHistoryPageChars,
  shouldOpenRoomAtUnread,
  extractInlineMentionIds,
  extractInlineRoleMentions,
  formatGuestAgentName,
  formatGuestMemberLabel,
  formatRoomLatency,
  formatInlineMention,
  MAX_ROOM_INVITE_USES,
  parseRoomInviteMaxUses,
  formatInlineRoleMention,
  formatRoomQuote,
  isGroupContinuation,
  isHumanRoomMember,
  mergeRoomMentions,
  normalizeRestoredRoomDraft,
  planReplyAutoMention,
  resolveRoomTimelineInitialSurface,
  roomDefaultResponderCandidates,
  roomInlineSegments,
  roomOwnerLabel,
  roomStoppableDeliveries,
  roomStoppingDeliveries,
  visibleRoomExtraMentions,
  visibleRoomMessageMentions,
} from '../app/roomMessage.ts';

const REMOTE_ROOT = 'a'.repeat(64);
const REMOTE_SESSION = `maka://root/${REMOTE_ROOT}/session/remote_1`;

test('roomStoppableDeliveries keeps only stoppable queued, working, and waiting deliveries', () => {
  const stoppable = [
    { kind: 'queued', sessionId: 'agent_1', messageId: 'm1', stoppable: true },
    { kind: 'working', sessionId: 'agent_2', messageId: 'm1', stoppable: true },
    { kind: 'waiting', sessionId: 'agent_3', messageId: 'm1', pendingCount: 2, stoppable: true },
  ];
  const excluded = [
    { kind: 'queued', sessionId: 'agent_4', messageId: 'm1' },
    { kind: 'working', sessionId: 'agent_5', messageId: 'm1', stoppable: false },
    { kind: 'waiting', sessionId: 'agent_6', messageId: 'm1', pendingCount: 1, stoppable: false },
    { kind: 'stopped', sessionId: 'agent_7', messageId: 'm1' },
    { kind: 'replied', sessionId: 'agent_8', messageId: 'm1', replyMessageId: 'r1' },
    { kind: 'failed', sessionId: 'agent_9', messageId: 'm1', reason: 'agent_model_unavailable' },
    { kind: 'reacted', sessionId: 'agent_10', messageId: 'm1', emoji: '👍' },
    { kind: 'silent', sessionId: 'agent_11', messageId: 'm1' },
    { kind: 'rejected', sessionId: 'agent_12', reason: 'agent_room_hop_limit_reached' },
  ];
  assert.deepEqual(roomStoppableDeliveries([...stoppable, ...excluded]), stoppable);
  assert.deepEqual(roomStoppableDeliveries(undefined), []);
  assert.deepEqual(roomStoppableDeliveries([]), []);
});

test('roomStoppingDeliveries keeps only working and waiting deliveries flagged stopping', () => {
  const stopping = [
    { kind: 'working', sessionId: 'agent_1', messageId: 'm1', stopping: true },
    { kind: 'waiting', sessionId: 'agent_2', messageId: 'm1', pendingCount: 1, stopping: true },
  ];
  const excluded = [
    { kind: 'working', sessionId: 'agent_3', messageId: 'm1' },
    { kind: 'working', sessionId: 'agent_4', messageId: 'm1', stopping: false },
    { kind: 'waiting', sessionId: 'agent_5', messageId: 'm1', pendingCount: 1 },
    { kind: 'waiting', sessionId: 'agent_6', messageId: 'm1', pendingCount: 1, stopping: false },
    { kind: 'queued', sessionId: 'agent_7', messageId: 'm1', stopping: true },
    { kind: 'stopped', sessionId: 'agent_8', messageId: 'm1' },
    { kind: 'replied', sessionId: 'agent_9', messageId: 'm1', replyMessageId: 'r1' },
    { kind: 'failed', sessionId: 'agent_10', messageId: 'm1', reason: 'agent_model_unavailable' },
  ];
  assert.deepEqual(roomStoppingDeliveries([...stopping, ...excluded]), stopping);
  assert.deepEqual(roomStoppingDeliveries(undefined), []);
  assert.deepEqual(roomStoppingDeliveries([]), []);
});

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
    '> **\\u005b@A](maka://session/s1)**\n> line',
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

test('visibleRoomMessageMentions returns structured-only mentions across local, remote, and guest IDs', () => {
  assert.deepEqual(
    visibleRoomMessageMentions({
      text: 'Hello team',
      mentions: ['s_local', REMOTE_SESSION, 'agent_0123456789abcdef'],
    }),
    ['s_local', REMOTE_SESSION, 'agent_0123456789abcdef'],
  );
  assert.deepEqual(visibleRoomMessageMentions({ text: 'Hello team' }), []);
  assert.deepEqual(visibleRoomMessageMentions({ text: 'Hello team', mentions: null }), []);
});

test('visibleRoomMessageMentions deduplicates inline links and session-prefixed mentions', () => {
  const text = `ping [@Local](maka://session/s_local) [@Remote](${REMOTE_SESSION})`;
  assert.deepEqual(
    visibleRoomMessageMentions({
      text,
      mentions: ['s_local', 'maka://session/s_local', REMOTE_SESSION, 's_other'],
    }),
    ['s_other'],
  );
  assert.deepEqual(
    visibleRoomMessageMentions({
      text: '',
      mentions: ['s_local', 'maka://session/s_local', ' s_local '],
    }),
    ['s_local'],
  );
});

test('visibleRoomMessageMentions keeps structured chips when only plain-text @Name appears', () => {
  assert.deepEqual(
    visibleRoomMessageMentions({ text: '@Local please check', mentions: ['s_local'] }),
    ['s_local'],
  );
});

test('visibleRoomMessageMentions ignores blockquoted inline links', () => {
  const text = `> [@Local](maka://session/s_local)\n[@Other](maka://session/s_other)`;
  assert.deepEqual(visibleRoomMessageMentions({ text, mentions: ['s_local', 's_other'] }), [
    's_local',
  ]);
});

test('visibleRoomMessageMentions keeps structured chips when literal mention appears only in code or escaped brackets', () => {
  const fenced = '```markdown\n[@Local](maka://session/s_local)\n```\nPlease check.';
  assert.deepEqual(visibleRoomMessageMentions({ text: fenced, mentions: ['s_local'] }), [
    's_local',
  ]);
  const tildeFenced = '~~~\n[@Local](maka://session/s_local)\n~~~';
  assert.deepEqual(visibleRoomMessageMentions({ text: tildeFenced, mentions: ['s_local'] }), [
    's_local',
  ]);
  const inlineCode = 'Use `[@Local](maka://session/s_local)` as an example.';
  assert.deepEqual(visibleRoomMessageMentions({ text: inlineCode, mentions: ['s_local'] }), [
    's_local',
  ]);
  const escaped = 'Literal \\[@Local](maka://session/s_local) syntax';
  assert.deepEqual(visibleRoomMessageMentions({ text: escaped, mentions: ['s_local'] }), [
    's_local',
  ]);
  const escapedBackslashThenLink = 'Prefix \\\\[@Local](maka://session/s_local) real link';
  assert.deepEqual(
    visibleRoomMessageMentions({ text: escapedBackslashThenLink, mentions: ['s_local'] }),
    [],
  );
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
    '> **\\u005b@A](maka://session/s2).pdf · Page 2**\n> ' +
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

  const byBaka = buildRoomMentionChoices({
    roomId: 's_room',
    members,
    sessions: [],
    alreadyMentioned: new Set(),
    query: 'baka',
    allLabel: 'All room members',
    allKeywords: ['all'],
  });
  assert.deepEqual(
    byBaka.map((entry) => [entry.id, entry.title]),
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

test('reply auto-mentions stay isolated from manual mentions across cancel, switch, and draft restore', () => {
  const selfSessionId = 'room-1';

  // Replying to agent A auto-adds A; cancelling clears A completely.
  let extraMentions = [];
  let replyAutoMention = planReplyAutoMention({
    sender: 'agent-a',
    selfSessionId,
    text: '',
    extraMentions,
  });
  assert.equal(replyAutoMention, 'agent-a');
  assert.deepEqual(
    mergeRoomMentions({ text: '', extraMentions, replyAutoMention, selfSessionId }),
    ['agent-a'],
  );
  assert.deepEqual(
    visibleRoomExtraMentions({ text: '', extraMentions, replyAutoMention, selfSessionId }),
    ['agent-a'],
  );

  // Cancelling reply clears only replyAutoMention.
  replyAutoMention = null;
  assert.deepEqual(
    mergeRoomMentions({ text: '', extraMentions, replyAutoMention, selfSessionId }),
    [],
  );

  // Switching reply from A to B replaces A with B instead of accumulating [A, B].
  replyAutoMention = planReplyAutoMention({
    sender: 'agent-a',
    selfSessionId,
    text: '',
    extraMentions,
  });
  replyAutoMention = planReplyAutoMention({
    sender: 'agent-b',
    selfSessionId,
    text: '',
    extraMentions,
  });
  assert.deepEqual(
    mergeRoomMentions({ text: '', extraMentions, replyAutoMention, selfSessionId }),
    ['agent-b'],
  );

  // Manual inline @A or manual extra chip A is NOT owned by reply, so cancelling reply preserves A.
  const inlineText = `Hi ${formatInlineMention('agent-a', 'Agent A')}`;
  assert.equal(
    planReplyAutoMention({
      sender: 'agent-a',
      selfSessionId,
      text: inlineText,
      extraMentions: [],
    }),
    null,
  );
  assert.deepEqual(
    mergeRoomMentions({
      text: inlineText,
      extraMentions: [],
      replyAutoMention: null,
      selfSessionId,
    }),
    ['agent-a'],
  );

  extraMentions = ['agent-a'];
  assert.equal(
    planReplyAutoMention({
      sender: 'agent-a',
      selfSessionId,
      text: '',
      extraMentions,
    }),
    null,
  );
  assert.deepEqual(
    mergeRoomMentions({ text: '', extraMentions, replyAutoMention: null, selfSessionId }),
    ['agent-a'],
  );

  // Restoring a saved draft preserves manual mentions vs replyAutoMention directly — even before
  // any async history lookup runs — so cancelling or switching reply drops only replyAutoMention.
  const restored = normalizeRestoredRoomDraft({
    text: '',
    mentions: ['agent-c'],
    replyTo: 'msg-a',
    replyAutoMention: 'agent-a',
    selfSessionId,
  });
  assert.deepEqual(restored, {
    extraMentions: ['agent-c'],
    replyAutoMention: 'agent-a',
  });
  // Cancelling reply right after restore drops agent-a and keeps manual agent-c.
  assert.deepEqual(
    mergeRoomMentions({
      text: '',
      extraMentions: restored.extraMentions,
      replyAutoMention: null,
      selfSessionId,
    }),
    ['agent-c'],
  );
  // Switching reply right after restore from A to B drops A and adds B while keeping manual C.
  const switchedReplyAuto = planReplyAutoMention({
    sender: 'agent-b',
    selfSessionId,
    text: '',
    extraMentions: restored.extraMentions,
  });
  assert.deepEqual(
    mergeRoomMentions({
      text: '',
      extraMentions: restored.extraMentions,
      replyAutoMention: switchedReplyAuto,
      selfSessionId,
    }),
    ['agent-c', 'agent-b'],
  );

  // Manual chip A + reply to A persists as mentions:['agent-a'], replyAutoMention:null,
  // so reopening and cancelling reply preserves manual A.
  const manualPlusReplyRestored = normalizeRestoredRoomDraft({
    text: '',
    mentions: ['agent-a'],
    replyTo: 'msg-a',
    replyAutoMention: null,
    selfSessionId,
  });
  assert.deepEqual(manualPlusReplyRestored, {
    extraMentions: ['agent-a'],
    replyAutoMention: null,
  });
  assert.deepEqual(
    mergeRoomMentions({
      text: '',
      extraMentions: manualPlusReplyRestored.extraMentions,
      replyAutoMention: null,
      selfSessionId,
    }),
    ['agent-a'],
  );

  // Restoring a draft with inline @A or null replyTo drops redundant/orphaned replyAutoMention.
  assert.deepEqual(
    normalizeRestoredRoomDraft({
      text: inlineText,
      mentions: ['agent-a'],
      replyTo: 'msg-a',
      replyAutoMention: 'agent-a',
      selfSessionId,
    }),
    { extraMentions: [], replyAutoMention: null },
  );
  assert.deepEqual(
    normalizeRestoredRoomDraft({
      text: '',
      mentions: [],
      replyTo: null,
      replyAutoMention: 'agent-a',
      selfSessionId,
    }),
    { extraMentions: [], replyAutoMention: null },
  );
});

test('canHydrateRoomTailFromCache allows tail hydration unless saved reading anchor sits off-tail', () => {
  const tailPage = {
    items: [
      {
        id: 'm1',
        sequence: 1,
        at: 1000,
        author: { kind: 'human' },
        content: { text: 'hello', attachments: [] },
        mentions: [],
        deliveries: [],
      },
      {
        id: 'm2',
        sequence: 2,
        at: 2000,
        author: { kind: 'human' },
        content: { text: 'world', attachments: [] },
        mentions: [],
        deliveries: [],
      },
    ],
    through: 2,
    before: null,
    after: null,
  };
  assert.equal(canHydrateRoomTailFromCache(null, null), false);
  assert.equal(canHydrateRoomTailFromCache(tailPage, null), true);
  assert.equal(canHydrateRoomTailFromCache(tailPage, { messageId: 'm2', nearTail: true }), true);
  assert.equal(
    canHydrateRoomTailFromCache(tailPage, { messageId: 'm-older', nearTail: true }),
    false,
  );
  assert.equal(canHydrateRoomTailFromCache(tailPage, { messageId: 'm1', nearTail: false }), false);
  assert.ok(estimateRoomHistoryPageChars(tailPage) > 100);
});

test('shouldOpenRoomAtUnread jumps only when the first unread message starts above the viewport', () => {
  assert.equal(shouldOpenRoomAtUnread(-1, { index: 5, offset: 0 }), false);
  assert.equal(shouldOpenRoomAtUnread(5, null), false);
  assert.equal(shouldOpenRoomAtUnread(3, { index: 5, offset: 0 }), true);
  assert.equal(shouldOpenRoomAtUnread(5, { index: 5, offset: 12 }), true);
  assert.equal(shouldOpenRoomAtUnread(5, { index: 5, offset: 0 }), false);
  assert.equal(shouldOpenRoomAtUnread(5, { index: 5, offset: -10 }), false);
  assert.equal(shouldOpenRoomAtUnread(7, { index: 5, offset: 24 }), false);
});

test('applyRoomWatchUpdate calibrates metadata when initial revision is unset even at matching through', async () => {
  const initial = { through: 10, revision: null };
  let refreshCalls = 0;
  let appendArgs = null;
  const okSameThrough = await applyRoomWatchUpdate(
    initial,
    { through: 10, revision: 4 },
    {
      hasAfterCursor: () => false,
      loadedThrough: () => 10,
      onThrough: () => {},
      onUnseenDelta: () => {},
      appendNew: async (refreshExisting, targetThrough) => {
        appendArgs = { refreshExisting, targetThrough };
        return true;
      },
      refreshExisting: async () => {
        refreshCalls += 1;
        return true;
      },
    },
  );
  assert.equal(okSameThrough, true);
  assert.equal(refreshCalls, 1);
  assert.equal(appendArgs, null);
  assert.deepEqual(initial, { through: 10, revision: 4 });

  // When a newer message and edit landed in the concurrent window, appendNew refreshes existing rows too.
  const behind = { through: 10, revision: null };
  let loaded = 10;
  const okBehind = await applyRoomWatchUpdate(
    behind,
    { through: 12, revision: 5 },
    {
      hasAfterCursor: () => false,
      loadedThrough: () => loaded,
      onThrough: () => {},
      onUnseenDelta: () => {},
      appendNew: async (refreshExisting, targetThrough) => {
        appendArgs = { refreshExisting, targetThrough };
        loaded = targetThrough;
        return true;
      },
      refreshExisting: async () => true,
    },
  );
  assert.equal(okBehind, true);
  assert.deepEqual(appendArgs, { refreshExisting: true, targetThrough: 12 });
  assert.deepEqual(behind, { through: 12, revision: 5 });
});

test('roomDefaultResponderCandidates excludes humans, unavailable, archived, and self room', () => {
  const members = [
    { sessionId: 'human', title: 'Owner', activity: 'idle', workspacePath: '' },
    { sessionId: 'guest_human_m1', title: 'Guest', activity: 'idle', workspacePath: '' },
    { sessionId: 'room_1', title: 'Self', activity: 'idle', workspacePath: '' },
    { sessionId: 'agent_1', title: 'Local Bot', activity: 'idle', workspacePath: '' },
    {
      sessionId: 'remote_1',
      rootId: REMOTE_ROOT,
      title: 'Remote Bot',
      activity: 'idle',
      workspacePath: '',
    },
    { sessionId: 'guest_agent_m1', title: 'Guest Bot', activity: 'idle', workspacePath: '' },
    {
      sessionId: 'agent_archived',
      title: 'Archived Bot',
      activity: 'idle',
      workspacePath: '',
      archived: true,
    },
    {
      sessionId: 'agent_gone',
      title: 'Deleted Bot',
      activity: 'idle',
      workspacePath: '',
      unavailable: true,
    },
  ];
  const candidates = roomDefaultResponderCandidates(members, 'room_1');
  assert.deepEqual(
    candidates.map((m) =>
      m.rootId ? `maka://root/${m.rootId}/session/${m.sessionId}` : m.sessionId,
    ),
    ['agent_1', REMOTE_SESSION, 'guest_agent_m1'],
  );
});

test('effectiveRoomDeliveryTargets applies default responder only when no mentions or reply target exist', () => {
  assert.deepEqual(
    effectiveRoomDeliveryTargets({
      mentions: [],
      replyTo: null,
      defaultResponder: 'agent_1',
    }),
    ['agent_1'],
  );
  assert.deepEqual(
    effectiveRoomDeliveryTargets({
      mentions: ['agent_2'],
      replyTo: null,
      defaultResponder: 'agent_1',
    }),
    ['agent_2'],
  );
  assert.deepEqual(
    effectiveRoomDeliveryTargets({
      mentions: [],
      inlineRoles: ['reviewer'],
      replyTo: null,
      defaultResponder: 'agent_1',
    }),
    [],
  );
  assert.deepEqual(
    effectiveRoomDeliveryTargets({
      mentions: [],
      replyTo: 'msg_1',
      defaultResponder: 'agent_1',
    }),
    [],
  );
  assert.deepEqual(
    effectiveRoomDeliveryTargets({
      mentions: [],
      replyTo: null,
      defaultResponder: null,
    }),
    [],
  );
});
