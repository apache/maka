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
  bakaReplyHeaders,
  bakaChatHidesRow,
  bakaTurnActivity,
  bakaTurnEnding,
  createBakaTranscriptCore,
  parseBakaMessageSequence,
  replyToBakaMessage,
  shouldAcknowledgeBakaReply,
  summarizeBakaReplyExcerpt,
  summarizeTextExcerpt,
} from '../app/bakaTranscriptCore.ts';
import {
  appendDistinctDraftQuotes,
  restoredDraftQuotes,
  setDraftReplyQuote,
  upsertDraftQuote,
} from '../../../../plugins/agent/conversations/ui/sendReceipt.ts';
import {
  bakaUserMessagePreviewLines,
  hasHardLineOverflow,
  isTextLayoutOverflowing,
  normalizeUserMessagePreviewText,
  userMessagePreview,
} from '../../../../plugins/shared/userMessagePreview.ts';
import {
  HistoryRows,
  activityMessage,
  hidesActivityPreview,
  isInternalControlOrigin,
  senderSession,
  canRegenerateFromText,
  historyFollowPosition,
  historyFollowTail,
  roomOnlyTurns,
  roomTurnNeedsBackfill,
  chatTurnVisibility,
  userAuthored,
} from '../app/history.ts';
import { groupHasAgentMessages, projectProcessGroups, turnOutcome } from '../app/processGroups.ts';
import { buildTurnNavigationItems } from '../app/turnNavigationCore.ts';

const SESSION = 'baka-session';
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

const row = (id, text, sequence, extra = {}) => ({
  key: `live:${sequence}/body`,
  messageId: id,
  field: 'body',
  role: 'assistant',
  text,
  position: { kind: 'live', sequence, itemIndex: 0 },
  order: { path: [sequence], itemIndex: 0 },
  fragments: [{ offset: 0, text }],
  ...extra,
});

test('outboxStatus tracks initial Baka outbox sync lifecycle from loading to ready or failed', async () => {
  let releasePage;
  const botHost = {
    query: async (_endpoint, _method, input) => {
      if (input.limit === 0) return { sessionId: SESSION, isBaka: true, through: 1, messages: [] };
      return await new Promise((resolve) => {
        releasePage = () =>
          resolve({
            sessionId: SESSION,
            isBaka: true,
            through: 1,
            messages: [
              {
                sequence: 1,
                messageId: 'm1',
                index: 0,
                text: 'Ready reply',
                at: 1,
                turnId: 'turn-1',
              },
            ],
          });
      });
    },
    subscribe: async () => ({
      next: () => new Promise(() => {}),
      close: async () => {},
    }),
  };
  const botCore = createBakaTranscriptCore(
    botHost,
    SESSION,
    () => {},
    undefined,
    () => SESSION,
  );
  await settle();
  assert.equal(botCore.outboxStatus(), 'loading');
  releasePage();
  await settle();
  await settle();
  assert.equal(botCore.outboxStatus(), 'ready');
  assert.deepEqual(
    botCore.forTurn('turn-1').map((entry) => entry.text),
    ['Ready reply'],
  );
  botCore.close();

  const failingCore = createBakaTranscriptCore(
    {
      query: async () => {
        throw new Error('persistent failure');
      },
      subscribe: async () => ({
        next: () => new Promise(() => {}),
        close: async () => {},
      }),
    },
    SESSION,
    () => {},
    async () => {},
    () => SESSION,
  );
  for (let i = 0; i < 10; i++) await settle();
  assert.equal(failingCore.outboxStatus(), 'failed');
  failingCore.close();
});

test('task updates stay out of chat and expand as Host activity without a sender', () => {
  const direct = row('question', 'How is it going?', 1, {
    role: 'user',
    turnId: 'turn',
  });
  const update = row('tasks', 'Build finished', 2, {
    role: 'user',
    turnId: 'turn',
    origin: { kind: 'work_facts_delta' },
  });
  assert.equal(senderSession(update.origin), null);
  assert.equal(userAuthored(update), false);
  assert.equal(bakaChatHidesRow(direct), false);
  assert.equal(bakaChatHidesRow(update), true);
  assert.equal(historyFollowTail([direct, update], 'chat'), direct);
  assert.equal(historyFollowTail([direct, update], 'conversation'), update);
  const projected = projectProcessGroups({
    rows: [direct, update],
    toolActivity: [],
    activeTurnId: 'turn',
  });
  assert.deepEqual(
    projected.entries.map((entry) => entry.kind),
    ['message', 'process'],
  );
  assert.equal(projected.rowsById.get(projected.entries[1].rowIds[0]).text, 'Build finished');
});

test('baka chat follow tail preserves host-origin anchor and closedStarts never skips past tail', () => {
  const direct = row('u-1', 'Direct', 10, {
    role: 'user',
    field: 'body',
    turnId: 'turn-1',
    fragments: [{ offset: 0, text: 'Direct' }],
  });
  const workerAnchor = row('u-2', 'Worker report', 20, {
    role: 'user',
    field: 'body',
    turnId: 'turn-2',
    origin: { kind: 'baka_worker', sessionId: 'worker-1' },
    fragments: [{ offset: 0, text: 'Worker report' }],
  });

  // Ordinary chat skips activity user rows, while Baka Chat keeps SendUser host-origin anchors.
  assert.equal(historyFollowTail([direct, workerAnchor], 'chat', false), direct);
  assert.equal(historyFollowTail([direct, workerAnchor], 'chat', true), workerAnchor);

  // closedStarts after the loaded tail must not jump past intervening rows.
  assert.deepEqual(historyFollowPosition(direct, [], [25]), {
    kind: 'after',
    cursor: { position: direct.position, field: 'body', offset: 0 },
  });
  // closedStarts at or before the loaded tail re-reads from that earlier start seat.
  assert.deepEqual(historyFollowPosition(workerAnchor, [], [15]), {
    kind: 'event',
    sequence: 15,
  });
  // Without a loaded tail, follow starts from the beginning rather than skipping ahead.
  assert.deepEqual(historyFollowPosition(undefined, [], [25]), { kind: 'start' });
});

test('discovery openings project as process activity, stay non-regenerable, and exclude sender sessions', () => {
  const human = row('m1', 'Check releases', 1, {
    role: 'user',
    turnId: 't1',
    attachments: [],
    hasReferences: false,
  });
  const opening = row('m2', 'Scheduled instructions', 2, {
    role: 'user',
    turnId: 't2',
    origin: { kind: 'discovery', taskId: 'task-1', title: 'Check releases' },
    attachments: [],
    hasReferences: false,
  });
  const report = row('m3', 'Findings', 3, {
    role: 'user',
    turnId: 't3',
    origin: { kind: 'discovery_report', sessionId: 'worker-1' },
    attachments: [],
    hasReferences: false,
  });
  const history = new HistoryRows();
  history.put([human, opening, report]);

  assert.deepEqual([...history.senderIds], ['worker-1']);
  assert.equal(historyFollowTail(history.ordered, 'chat'), human);
  assert.equal(historyFollowTail([human, opening], 'chat'), human);
  assert.equal(historyFollowTail([human, opening], 'conversation'), opening);
  assert.equal(canRegenerateFromText(human), true);
  assert.equal(canRegenerateFromText(opening), false);
  assert.equal(canRegenerateFromText(report), false);

  const projected = projectProcessGroups({
    rows: [human, opening],
    toolActivity: [],
    activeTurnId: 't2',
  });
  assert.deepEqual(
    projected.entries.map((entry) => entry.kind),
    ['message', 'process'],
  );
  assert.equal(projected.rowsById.get(projected.entries[1].rowIds[0]), opening);
});

test('cross_root messages project as process activity without leaking remote senderSession', () => {
  const human = row('m1', 'Check remote node', 1, {
    role: 'user',
    turnId: 't1',
    attachments: [],
    hasReferences: false,
  });
  const withSession = row('m2', '**Build passed** on remote host', 2, {
    role: 'user',
    turnId: 't2',
    origin: {
      kind: 'cross_root',
      rootId: 'root-remote-alpha',
      sessionId: 'remote-session-42',
      hopCount: 1,
    },
    attachments: [],
    hasReferences: false,
  });
  const rootOnly = row('m3', 'Status ping', 3, {
    role: 'user',
    turnId: 't3',
    origin: {
      kind: 'cross_root',
      rootId: 'root-remote-beta',
      sessionId: null,
      hopCount: 1,
    },
    attachments: [],
    hasReferences: false,
  });

  assert.equal(activityMessage(withSession.origin), true);
  assert.equal(activityMessage(rootOnly.origin), true);
  assert.equal(senderSession(withSession.origin), null);
  assert.equal(senderSession(rootOnly.origin), null);

  const history = new HistoryRows();
  history.put([human, withSession, rootOnly]);
  assert.deepEqual([...history.senderIds], []);
  assert.equal(historyFollowTail(history.ordered, 'chat'), human);
  assert.equal(historyFollowTail([human, withSession], 'conversation'), withSession);
  assert.equal(canRegenerateFromText(withSession), false);
  assert.equal(canRegenerateFromText(rootOnly), false);

  const projected = projectProcessGroups({
    rows: [human, withSession],
    toolActivity: [],
    activeTurnId: 't2',
  });
  assert.deepEqual(
    projected.entries.map((entry) => entry.kind),
    ['message', 'process'],
  );
  assert.equal(projected.rowsById.get(projected.entries[1].rowIds[0]), withSession);
  assert.equal(
    groupHasAgentMessages(projected.entries[1], (id) => projected.rowsById.get(id)),
    true,
  );
});

test('roomOnlyTurns identifies turns initiated solely by a Room while preserving direct and mixed turns', () => {
  const directUser = row('d1', 'Hi', 1, { role: 'user', field: 'body', turnId: 'direct' });
  const roomOnlyUser = row('r1', 'From room', 2, {
    role: 'user',
    field: 'body',
    turnId: 'room-only',
    origin: { kind: 'room', sessionId: 'room-1', messageId: 'rm-1', author: { kind: 'human' } },
  });
  const mixedDirect = row('m1', 'Direct start', 3, {
    role: 'user',
    field: 'body',
    turnId: 'mixed',
  });
  const mixedRoom = row('m2', 'Interleaved room', 4, {
    role: 'user',
    field: 'body',
    turnId: 'mixed',
    origin: { kind: 'room', sessionId: 'room-1', messageId: 'rm-2', author: { kind: 'human' } },
  });
  const sessionUser = row('s1', 'From session', 5, {
    role: 'user',
    field: 'body',
    turnId: 'from-session',
    origin: { kind: 'session', execution: { sessionId: 'other' } },
  });

  const hidden = roomOnlyTurns([directUser, roomOnlyUser, mixedDirect, mixedRoom, sessionUser]);
  assert.deepEqual([...hidden], ['room-only']);
});

test('shouldAcknowledgeBakaReply clears unread at or past the latest reply and when pushed above history tail', () => {
  const base = {
    latest: { turnId: 'turn-reply', at: 1000 },
    displayKeys: ['row/1', 'baka/turn-reply', 'quiet/2', 'quiet/3'],
    visibleRows: new Set(['baka/turn-reply']),
    reading: 'chat',
    ready: true,
    atHistoryTail: true,
    historyFollowPaused: false,
    innerReaderOpen: false,
    historyBelow: false,
    navigating: false,
    running: false,
    outboxReady: true,
    hasTurnInHistory: true,
    hasOlderHistory: false,
    earliestRowTimestamp: 900,
  };

  // Directly visible reply acknowledges.
  assert.equal(shouldAcknowledgeBakaReply(base), true);
  // Scrolled past the reply into subsequent quiet turns at the bottom still acknowledges.
  assert.equal(
    shouldAcknowledgeBakaReply({ ...base, visibleRows: new Set(['quiet/2', 'quiet/3']) }),
    true,
  );
  // Scrolled up above the reply does not prematurely acknowledge.
  assert.equal(shouldAcknowledgeBakaReply({ ...base, visibleRows: new Set(['row/1']) }), false);
  // Trajectory view does not acknowledge unseen Baka Chat replies.
  assert.equal(shouldAcknowledgeBakaReply({ ...base, reading: 'trajectory' }), false);

  // Reply pushed above the loaded history tail window by subsequent quiet/room turns
  // acknowledges once the user reaches the bottom of the tail.
  assert.equal(
    shouldAcknowledgeBakaReply({
      ...base,
      latest: { turnId: 'turn-older', at: 500 },
      displayKeys: ['quiet/10', 'quiet/11'],
      visibleRows: new Set(['quiet/11']),
      hasTurnInHistory: false,
      hasOlderHistory: true,
      earliestRowTimestamp: 900,
    }),
    true,
  );

  // Brand-new outbox reply whose turn has not yet arrived in history does not prematurely acknowledge.
  assert.equal(
    shouldAcknowledgeBakaReply({
      ...base,
      latest: { turnId: 'turn-brand-new', at: 2000 },
      displayKeys: ['quiet/10', 'quiet/11'],
      visibleRows: new Set(['quiet/11']),
      hasTurnInHistory: false,
      hasOlderHistory: true,
      earliestRowTimestamp: 900,
    }),
    false,
  );
});

test('Room Space wakes stay in the trajectory and never replace direct input', () => {
  const wake = row('w', 'Space wake', 2, {
    role: 'user',
    turnId: 'turn',
    origin: { kind: 'room_space', roomId: 'room-1', spaceId: 'wake', seatId: 'agent-1' },
  });
  const mention = row('r', 'Mention', 1, {
    role: 'user',
    turnId: 'turn',
    origin: { kind: 'room', sessionId: 'room-1', messageId: 'rm-1', author: { kind: 'human' } },
  });
  const direct = row('d', 'Direct', 1, { role: 'user', turnId: 'turn' });
  assert.deepEqual([...roomOnlyTurns([wake])], ['turn']);
  const folded = { ...wake, text: '', messageId: undefined, work: { messages: 1 } };
  assert.equal(roomOnlyTurns([folded]).size, 0);
  assert.equal(roomOnlyTurns([folded, wake]).size, 0);
  const fork = { kind: 'snapshot', path: ['branch'], snapshot: 's' };
  const inherited = { ...folded, position: { ...wake.position, ...fork } };
  assert.equal(roomOnlyTurns([inherited]).size, 1);
  assert.equal(roomOnlyTurns([{ ...inherited, origin: mention.origin }]).size, 1);
  const human = { ...direct, position: { ...direct.position, ...fork } };
  assert.equal(roomOnlyTurns([inherited, human]).size, 0);
  const mixed = { ...inherited, origin: undefined, work: { messages: 2 } };
  assert.equal(roomOnlyTurns([mixed, { ...wake, position: inherited.position }]).size, 0);
  assert.equal(userAuthored(mixed), false);
  const scheduled = { ...folded, origin: { kind: 'automation', automationId: 'a', title: 'A' } };
  assert.equal(roomOnlyTurns([scheduled, wake]).size, 0);
  const thought = { ...scheduled, role: 'assistant', field: 'thinking', position: human.position };
  assert.equal(roomOnlyTurns([inherited, thought]).size, 0);
  assert.deepEqual([...roomOnlyTurns([mention, wake])], ['turn']);
  assert.equal(roomOnlyTurns([direct, wake]).size, 0);
  assert.equal(roomOnlyTurns([wake, direct]).size, 0);
  assert.equal(historyFollowTail([direct, wake], 'chat'), direct);
  assert.equal(historyFollowTail([direct, wake], 'conversation'), wake);
  assert.equal(historyFollowTail([direct, wake], 'chat', true), wake);

  const projected = projectProcessGroups({
    rows: [direct, wake],
    toolActivity: [],
    activeTurnId: 'turn',
  });
  assert.deepEqual(
    projected.entries.map((entry) => entry.kind),
    ['message', 'process'],
  );
  assert.equal(projected.rowsById.get(projected.entries[0].rowId), direct);
  assert.equal(projected.rowsById.get(projected.entries[1].rowIds[0]), wake);
});

test('folded live Room inputs need earlier pages without hiding an admitted mixed turn', () => {
  const direct = row('d', 'Direct', 1, { role: 'user', turnId: 'turn' });
  for (const kind of ['room', 'room_space']) {
    const wake = row('w', 'Wake', 2, { role: 'user', turnId: 'turn', origin: { kind } });
    const folded = { ...wake, messageId: undefined, text: '', work: { messages: 1 } };
    assert.equal(roomTurnNeedsBackfill([folded]), true);
    assert.equal(roomTurnNeedsBackfill([folded, wake]), true);
    assert.equal(roomTurnNeedsBackfill([direct, folded, wake]), false);
    assert.equal(roomOnlyTurns([folded, wake]).size, 0);
    assert.equal(chatTurnVisibility([folded, wake]), 'visible');
    assert.equal(chatTurnVisibility([wake]), 'room');
    assert.equal(chatTurnVisibility([wake, direct]), 'visible');
  }
});

test('Baka projection keeps compaction and explicit replies without a spurious unanswered note', () => {
  const compact = row('c', '', 3, {
    turnId: 'turn',
    role: 'compaction',
    timing: { startedAt: 1, finished: { outcome: 'completed', at: 3 } },
    compaction: { durationMs: 2 },
  });
  const direct = row('d', 'Hello', 1, { role: 'user', turnId: 'turn' });
  const sleep = row('s', '', 2, {
    role: 'tool_call',
    turnId: 'turn',
    tool: {
      toolUseId: 'sleep',
      call: { name: 'sleep', position: { kind: 'live', sequence: 2, itemIndex: 0 } },
    },
  });
  const ending = (rows, sent) => {
    const section = projectProcessGroups({ rows, toolActivity: [], activeTurnId: null });
    const turn = section.turns.get('turn');
    assert.equal(turnOutcome(turn), 'completed');
    assert.ok(
      section.entries.some(
        (entry) => entry.kind === 'message' && section.rowsById.get(entry.rowId) === compact,
      ),
    );
    return bakaTurnEnding({
      finished: !turn.active,
      outcome: turnOutcome(turn),
      sent,
      activity: bakaTurnActivity(section.rowsById.values()).get('turn'),
    });
  };
  assert.equal(ending([compact], false), 'other');
  assert.equal(ending([compact], true), 'replied');
  assert.equal(ending([direct, compact], false), 'unanswered');
  assert.equal(ending([direct, sleep, compact], false), 'quiet');
  assert.equal(ending([{ ...direct, foldedWork: { slept: true } }, compact], false), 'quiet');
});

test('a folded wake anchors the Baka SendUser reply without creating a direct prompt', () => {
  const rows = new HistoryRows();
  const anchor = row(undefined, '', 1, {
    role: 'user',
    turnId: 'sent',
    origin: null,
    work: { messages: 1 },
  });
  rows.put([anchor]);
  assert.equal(historyFollowTail(rows.ordered, 'chat', true), anchor);
  const navigation = (messages) =>
    buildTurnNavigationItems({
      landmarks: { through: 1, items: [] },
      userRows: rows.userRows.values(),
      rowsByTurn: rows.byTurn,
      reading: 'chat',
      bakaView: 'baka',
      bakaMessagesForTurn: () => messages,
    });
  assert.deepEqual(navigation([]), []);
  const [reply] = navigation([{ turnId: 'sent', text: 'Personal alert' }]);
  assert.equal(reply.label, 'Personal alert');
  assert.equal(reply.bakaReply, true);
  assert.deepEqual(reply.anchor.position, anchor.position);
});

test('Baka long user message preview uses 7-line width-aware threshold while ordinary chats keep 5 lines', () => {
  const sixLines = ['任务一', '', '任务二', '1. 独立执行', '2. 不要统一总结', '3. 不改文件'].join(
    '\n',
  );
  // Ordinary chat (5-line default) folds 6-line messages.
  assert.notEqual(userMessagePreview(sixLines, false), null);
  // Baka main chat (7 lines, wide bubble) keeps 6-line messages unfolded.
  assert.equal(
    userMessagePreview(sixLines, false, {
      maxLines: bakaUserMessagePreviewLines,
      columnsPerLine: 64,
    }),
    null,
  );
  // Genuine 9-line overflow still folds cleanly in Baka main chat.
  const nineLines = Array.from({ length: 9 }, (_, i) => `第 ${i + 1} 行内容`).join('\n');
  const folded = userMessagePreview(nineLines, false, {
    maxLines: bakaUserMessagePreviewLines,
    columnsPerLine: 64,
  });
  assert.notEqual(folded, null);
  assert.ok(folded.endsWith('…'));
});

test('Baka headers follow visible replies and keep proactive discovery separate', () => {
  const empty = { sequence: 10, messageId: 'm10', index: 0, text: '', at: 1000 };
  const choice = {
    ...empty,
    sequence: 11,
    messageId: 'm11',
    at: 2000,
    choices: { id: 'c1', prompt: 'Proceed?', mode: 'single', options: [], allowOther: false },
  };
  const discovery = {
    ...empty,
    sequence: 12,
    messageId: 'm12',
    at: 3000,
    discovery: { recordId: 'rec', workerSessionId: 'investigation', workerTurnId: 'turn' },
  };
  const reply = { sequence: 13, messageId: 'm13', index: 0, text: 'Done', at: 4000 };
  assert.deepEqual([...bakaReplyHeaders([empty, choice, reply]).keys()], [11]);
  assert.deepEqual([...bakaReplyHeaders([empty, choice, discovery, reply]).keys()], [11, 12, 13]);
});

test('native onTextLayout overflow helper handles proportional CJK, wide Latin, and markdown links accurately', () => {
  const cjkSevenLines = Array.from(
    { length: 7 },
    (_, i) => `第${i + 1}行约二十个中文字符的内容`,
  ).join('\n');
  assert.equal(hasHardLineOverflow(cjkSevenLines, bakaUserMessagePreviewLines), false);
  // Real layout fits in 7 shaped lines => must NOT fold early.
  assert.equal(
    isTextLayoutOverflowing(
      cjkSevenLines.split('\n').map((text) => ({ text })),
      cjkSevenLines,
      bakaUserMessagePreviewLines,
    ),
    false,
  );

  // Wide Latin glyphs wrapping onto 8 shaped lines => MUST fold.
  const wideSevenParagraphs = Array.from({ length: 7 }, () => 'WWWWWWWWWWWWWWWW').join('\n');
  assert.equal(hasHardLineOverflow(wideSevenParagraphs, bakaUserMessagePreviewLines), false);
  const wrappedEightLines = [...Array.from({ length: 8 }, () => ({ text: 'WWWWWWWWWWWWWW' }))];
  assert.equal(
    isTextLayoutOverflowing(wrappedEightLines, wideSevenParagraphs, bakaUserMessagePreviewLines),
    true,
  );

  // Explicit 8 lines trigger synchronous hard overflow before layout measurement.
  const eightExplicitLines = Array.from({ length: 8 }, (_, i) => `line ${i + 1}`).join('\n');
  assert.equal(hasHardLineOverflow(eightExplicitLines, bakaUserMessagePreviewLines), true);

  // Markdown links normalize to their visible labels so long URLs do not skew measurement.
  assert.equal(
    normalizeUserMessagePreviewText('See [release notes](https://example.com/a/very/long/url)'),
    'See release notes',
  );
});

test('replyToBakaMessage summarizes code/attachments/choices and setDraftReplyQuote replaces only the reply target', () => {
  assert.equal(parseBakaMessageSequence('baka/42'), 42);
  assert.equal(parseBakaMessageSequence('baka/0'), null);
  assert.equal(parseBakaMessageSequence('msg-42'), null);

  const codeMsg = {
    sequence: 4,
    messageId: 'm4',
    index: 0,
    text: '```ts\nconst ok = true;\nconsole.log(ok);\n```',
    at: 1000,
    turnId: 't-1',
  };
  assert.equal(summarizeBakaReplyExcerpt(codeMsg), 'ts: const ok = true;');

  const attMsg = {
    sequence: 5,
    messageId: 'm5',
    index: 0,
    text: '',
    attachments: [
      { id: 'a1', name: 'report.pdf', mimeType: 'application/pdf', bytes: 10, kind: 'file' },
    ],
    at: 1001,
    turnId: 't-1',
  };
  assert.equal(summarizeBakaReplyExcerpt(attMsg), '[report.pdf]');

  const choiceMsg = {
    sequence: 6,
    messageId: 'm6',
    index: 0,
    text: '',
    choices: {
      id: 'c1',
      prompt: '确认发布到生产环境吗？',
      mode: 'single',
      options: [],
      allowOther: false,
    },
    at: 1002,
    turnId: 't-1',
  };
  assert.equal(summarizeBakaReplyExcerpt(choiceMsg), '确认发布到生产环境吗？');

  const reply1 = replyToBakaMessage(codeMsg, 'baka-session', 'Baka', 2000);
  assert.ok(reply1);
  assert.equal(reply1.isReply, true);
  assert.equal(reply1.sourceMessageId, 'baka/4');
  assert.equal(reply1.label, 'Baka');

  const ordinaryQuote = { text: 'ordinary passage', label: 'Doc', note: 'keep this note' };
  const afterFirst = setDraftReplyQuote([ordinaryQuote], reply1, []);
  assert.ok(afterFirst);
  assert.equal(afterFirst.quotes.length, 2);
  assert.equal(afterFirst.quotes[0].sourceMessageId, 'baka/4');
  assert.equal(afterFirst.quotes[1].note, 'keep this note');

  // Switching reply target replaces only the reply entry and keeps ordinary quotes intact.
  const reply2 = replyToBakaMessage(choiceMsg, 'baka-session', 'Baka', 2001);
  assert.ok(reply2);
  const afterSecond = setDraftReplyQuote(afterFirst.quotes, reply2, []);
  assert.ok(afterSecond);
  assert.equal(afterSecond.quotes.length, 2);
  assert.equal(afterSecond.quotes[0].sourceMessageId, 'baka/6');
  assert.equal(afterSecond.quotes[1].text, 'ordinary passage');

  // Draft recovery must preserve the single-isReply invariant: active reply B stays sole reply.
  const recovered = restoredDraftQuotes(afterSecond.quotes, [reply1, ordinaryQuote]);
  assert.equal(recovered.filter((q) => q.isReply).length, 1);
  assert.equal(recovered[0].sourceMessageId, 'baka/6');
  assert.equal(recovered.length, 2);

  // Restoring a reply into a draft with no active reply places it at index 0.
  const restoredIntoPlain = restoredDraftQuotes([ordinaryQuote], [reply1]);
  assert.equal(restoredIntoPlain.length, 2);
  assert.equal(restoredIntoPlain[0].isReply, true);
  assert.equal(restoredIntoPlain[0].sourceMessageId, 'baka/4');

  // appendDistinctDraftQuotes and upsertDraftQuote also enforce a single reply target.
  const appended = appendDistinctDraftQuotes(afterSecond.quotes, [reply1], []);
  assert.ok(appended);
  assert.equal(appended.filter((q) => q.isReply).length, 1);
  assert.equal(appended[0].sourceMessageId, 'baka/4');

  const upserted = upsertDraftQuote(afterSecond.quotes, reply1, []);
  assert.ok(upserted);
  assert.equal(upserted.quotes.filter((q) => q.isReply).length, 1);
  assert.equal(upserted.quotes[0].sourceMessageId, 'baka/4');

  // Two messages with identical first lines retain distinguishing body text + distinct IDs.
  const sameHeadA = {
    sequence: 10,
    messageId: 'm10',
    index: 0,
    text: '## Summary\nFirst build succeeded on Windows.',
    at: 3000,
    turnId: 't-same',
  };
  const sameHeadB = {
    sequence: 11,
    messageId: 'm11',
    index: 0,
    text: '## Summary\nSecond build failed on macOS.',
    at: 3001,
    turnId: 't-same',
  };
  const rA = replyToBakaMessage(sameHeadA, 'baka-session', 'Baka', 3002);
  const rB = replyToBakaMessage(sameHeadB, 'baka-session', 'Baka', 3003);
  assert.ok(rA && rB);
  assert.notEqual(rA.sourceMessageId, rB.sourceMessageId);
  assert.notEqual(rA.text, rB.text);
  assert.ok(rA.text.includes('Windows'));
  assert.ok(rB.text.includes('macOS'));

  // Truncating at REPLY_CONTEXT_MAX_CHARS (400) must never split a UTF-16 surrogate pair
  // (e.g. 🙂 spanning indices 398 and 399), keeping the quote valid UTF-16 / UTF-8.
  const prefix = `Build report\n${'a'.repeat(398 - 'Build report\n'.length)}`;
  assert.equal(prefix.length, 398);
  const emojiAtBoundary = {
    sequence: 12,
    messageId: 'm12',
    index: 0,
    text: `${prefix}🙂 tail`,
    at: 3004,
    turnId: 't-emoji',
  };
  const replyEmoji = replyToBakaMessage(emojiAtBoundary, 'baka-session', 'Baka', 3005);
  assert.ok(replyEmoji);
  assert.equal(replyEmoji.source?.truncated, true);
  assert.equal(replyEmoji.text.isWellFormed(), true);
  assert.equal(replyEmoji.text, `${prefix}…`);

  // One position earlier fits the complete emoji before the ellipsis.
  const emojiBeforeBoundary = {
    ...emojiAtBoundary,
    sequence: 13,
    text: `${prefix.slice(0, 397)}🙂 tail`,
  };
  const replyEmojiFits = replyToBakaMessage(emojiBeforeBoundary, 'baka-session', 'Baka', 3006);
  assert.ok(replyEmojiFits);
  assert.equal(replyEmojiFits.text.isWellFormed(), true);
  assert.equal(replyEmojiFits.text, `${prefix.slice(0, 397)}🙂…`);

  // Excerpt truncation must also preserve complete UTF-16 characters.
  const excerptWithEmoji = summarizeTextExcerpt(`${'x'.repeat(10)}🙂tail`, 12);
  assert.equal(excerptWithEmoji.isWellFormed(), true);
  assert.equal(excerptWithEmoji, `${'x'.repeat(10)}…`);
});

test('internal control origins isolate trigger payloads while preserving literal user input, session, and cross_root messages', () => {
  const triggerText =
    '[Trigger context]\nSummary: [[9263,"review",["PRR_1:2027-01-01T01:12:13Z"]]]\nData: {"pr":9263}';
  const automation = row('auto-1', triggerText, 1, {
    role: 'user',
    turnId: 'turn-auto',
    origin: { kind: 'automation', automationId: 'a-1', title: 'PR watch' },
  });
  const discovery = row('disc-1', triggerText, 2, {
    role: 'user',
    turnId: 'turn-disc',
    origin: { kind: 'discovery', taskId: 'd-1', title: 'Nightly scan' },
  });
  const humanSameText = row('human-1', triggerText, 3, {
    role: 'user',
    turnId: 'turn-human',
  });
  const crossRoot = { kind: 'cross_root', rootId: 'r-1', sessionId: 's-1', hopCount: 1 };
  const sessionOrigin = {
    kind: 'session',
    execution: { sessionId: 's-1', turnId: 't-1', runId: 'r-1' },
  };
  const receiptOrigin = { kind: 'session_completion', sessionId: 'w-1', messageId: 'm-1' };

  assert.equal(hidesActivityPreview(automation.origin), true);
  assert.equal(hidesActivityPreview(discovery.origin), true);
  assert.equal(hidesActivityPreview({ kind: 'work_facts_delta' }), true);
  assert.equal(hidesActivityPreview(undefined), false);
  assert.equal(hidesActivityPreview(crossRoot), false);
  assert.equal(hidesActivityPreview(sessionOrigin), false);

  assert.equal(isInternalControlOrigin(automation.origin), true);
  assert.equal(isInternalControlOrigin(discovery.origin), true);
  assert.equal(isInternalControlOrigin({ kind: 'work_facts_delta' }), true);
  assert.equal(isInternalControlOrigin({ kind: 'baka_worker', sessionId: 'w-1' }), true);
  assert.equal(isInternalControlOrigin({ kind: 'discovery_report', sessionId: 'w-2' }), true);
  assert.equal(isInternalControlOrigin({ kind: 'goal', goalId: 'g-1', objective: 'Ship' }), true);
  assert.equal(isInternalControlOrigin(undefined), false);
  assert.equal(isInternalControlOrigin(sessionOrigin), false);
  assert.equal(isInternalControlOrigin(crossRoot), false);
  assert.equal(isInternalControlOrigin(receiptOrigin), false);

  assert.equal(bakaChatHidesRow(automation), true);
  assert.equal(bakaChatHidesRow(discovery), true);
  assert.equal(bakaChatHidesRow(humanSameText), false);

  const projected = projectProcessGroups({
    rows: [automation, humanSameText],
    toolActivity: [],
    activeTurnId: 'turn-human',
  });
  assert.deepEqual(
    projected.entries.map((entry) => entry.kind),
    ['process', 'message'],
  );
  assert.equal(projected.rowsById.get(projected.entries[1].rowId).text, triggerText);
});
