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
import type { HistoryRow } from '../app/state/chat';
import {
  firstVisibleReplyKey,
  outlineBodyKey,
  outlineTurnIndex,
} from '../app/screens/chats/readingDrag.ts';
import {
  activityIncludesBodyRow,
  groupHistoryTurns,
  hasRailPrompts,
  promptReadingRow,
  promptEntries,
  promptAt,
  groupBakaActivity,
  needsOpeningPage,
  createOpeningPages,
  workerReceipt,
  detailsKey,
  detailsVisible,
  messageDetails,
} from '../app/state/historyTurns.ts';

function row(key: string, turnId: string, role = 'assistant', sourceCitation = false): HistoryRow {
  const first = {
    role,
    turnId,
    position: { kind: 'live' },
    sourceCitation,
    timestamp: sourceCitation ? 99 : 42,
    timing: {
      startedAt: 100,
      finished: { at: 90 },
      executorUsage: { durationMs: 600, tokens: { output_tokens: 14 } },
      promptCache: { inputTokens: 8, readTokens: 2 },
    },
  };
  return { key, first, last: first, text: key } as unknown as HistoryRow;
}

test('a steer moves turn totals to the last reply without clearing unrelated turns', () => {
  const [previous, before, , after] = groupHistoryTurns([
    row('previous', '1'),
    row('before', '2'),
    row('steer', '2', 'user'),
    row('after', '2'),
  ]);
  assert.equal(messageDetails(previous).elapsed, 600);
  assert.equal(messageDetails(before).usage, undefined);
  assert.equal(messageDetails(before).elapsed, undefined);
  assert.equal(messageDetails(after).usage?.output_tokens, 14);
});

test('final prose before a citation opens the turn caption with executor duration on clock skew', () => {
  const early = row('early', '1'),
    final = row('reply', '1');
  const [turn] = groupHistoryTurns([early, final, row('source', '1', 'assistant', true)]);
  const override = detailsKey(turn, final);
  assert.equal(detailsVisible(false, override, turn.key), true);
  assert.equal(detailsVisible(true, override, turn.key), false);
  assert.equal(detailsVisible(true, override, detailsKey(turn, early)), true);
  assert.equal(messageDetails(turn, early).usage, undefined);
  const details = messageDetails(turn);
  assert.equal(details.timestamp, 42);
  assert.equal(details.elapsed, 600);
  assert.equal(details.usage?.output_tokens, 14);
  assert.equal(details.rate, 0.25);
});

test('folded work on a prompt keeps a subsequent failure out of the reply text', () => {
  const prompt = row('prompt', '1', 'user');
  Object.assign(prompt.first, { foldedWork: {} });
  const failure = row('failed', '1', 'failure');
  const turns = groupHistoryTurns([prompt, failure]);
  assert.equal(turns.length, 2);
  assert.equal(turns[1].folded, prompt.first);
  assert.deepEqual(turns[1].failures, [failure]);
  assert.deepEqual(turns[1].bodies, []);
});

test('Baka publications follow the last live segment once, without moving reply details', () => {
  const imported = row('imported', '1');
  Object.assign(imported.first, {
    position: { kind: 'imported' },
    importedTurn: '1',
  });
  const turns = groupHistoryTurns(
    [row('before', '1'), row('steer', '1', 'user'), row('after', '1'), imported],
    new Map([
      [
        '1',
        [
          {
            key: 'baka/7/3',
            part: 'baka/3',
            at: 123456,
            text: 'Published',
            workerTitle: 'Build',
            replyToMessageId: 'request-1',
          },
        ],
      ],
    ]),
  );
  assert.deepEqual(
    turns.map(({ key }) => key),
    ['before', 'steer', 'after', 'baka/7/3', 'imported'],
  );
  assert.equal(messageDetails(turns[2]).usage?.output_tokens, 14);
  assert.equal(messageDetails(turns[3]).timestamp, 123456);
  assert.equal(turns[3].baka?.text, 'Published');
  assert.equal(turns[3].baka?.replyToMessageId, 'request-1');
});

test('expanded work links to the reporting session without leaking envelope or artifact paths', () => {
  const notice = row('notice', '1', 'user');
  const path = 'maka://session/child/attachments/shot';
  const runtime = 'maka://runtime/attachments/preview';
  const local = 'attachment:notes';
  notice.text = `SessionRead(...)

<worker_result>
See [report](${path}), ![preview](${runtime}) and [notes](${local})
</worker_result>

<worker_artifacts>
- shot (image/png, 10 bytes): ${path}
</worker_artifacts>`;
  assert.equal(workerReceipt(notice), undefined);
  Object.assign(notice.first, {
    origin: { kind: 'session_completion', sessionId: 'child', messageId: 'm' },
  });
  assert.deepEqual(workerReceipt(notice), {
    sessionId: 'child',
    excerpt: 'See report, preview and notes',
  });
  notice.text += `\n\n<failure_reason>\nDisconnected\n${path}\n${runtime}\n${local}\n</failure_reason>`;
  assert.equal(workerReceipt(notice)?.excerpt, 'Disconnected');
  notice.text = 'SessionRead(...)';
  assert.equal(workerReceipt(notice)?.excerpt, undefined);
});

test('a reply with two headings and a trailing citation resolves its body and turn', () => {
  const body = row('reply', '1');
  body.text = '# First\n\nText [link](https://example.org)\n\n## Second\n\nMore text';
  const original = body.text;
  const citation = row('source', '1', 'assistant', true);
  const turns = groupHistoryTurns([body, citation]);
  const top = firstVisibleReplyKey(turns, [0, 0]);
  assert.equal(top, 'source');
  assert.equal(outlineBodyKey(turns[0], top), 'reply');
  assert.equal(outlineTurnIndex(turns, top!), 0);
  assert.equal(outlineBodyKey(turns[0], 'another-turn'), undefined);
  assert.equal(outlineTurnIndex(turns, 'reply'), -1);
  assert.equal(body.text, original);
  const multiple = groupHistoryTurns([body, row('extra', '1'), citation])[0];
  assert.equal(outlineBodyKey(multiple, multiple.key), undefined);
});

function wake(id: string, tools: number, seconds = 8) {
  const item = row(id, id);
  Object.assign(item.first, {
    work: { tools, messages: 1, thoughts: 0 },
    timing: { startedAt: 100, finished: { at: 100 + seconds * 1000, outcome: 'completed' } },
  });
  return item;
}

test('Baka groups a quiet run once across prepend, live append and expansion', () => {
  const rows = [wake('a', 3), wake('b', 1, 6), wake('c', 3, 9), wake('d', 1, 7), wake('e', 3)];
  const [initial] = groupBakaActivity(groupHistoryTurns(rows.slice(1, 3)), new Set(), new Set());
  const open = new Set([initial.key]);
  const turns = groupHistoryTurns(rows);
  const [summary, ...rest] = groupBakaActivity(turns, new Set(), open);
  assert.equal(rest.length, 0);
  assert.equal(summary.key, initial.key);
  assert.equal(summary.quiet?.updates, 5);
  assert.equal(summary.quiet?.tools, 11);
  assert.equal(summary.quiet?.messages, 5);
  assert.equal(summary.quiet?.totalMs, 38000);
  const [header, ...children] = groupBakaActivity(turns, open, open);
  assert.deepEqual(header.quiet, summary.quiet);
  assert.deepEqual(
    children.map((t) => t.activityKey),
    turns.map((t) => t.activityKey),
  );
  assert.deepEqual(
    children.map((t) => t.groups),
    turns.map((t) => t.groups),
  );
  assert.deepEqual(
    children.map((t) => t.wake?.index),
    [0, 1, 2, 3, 4],
  );
});

test('Baka user input, published replies, assistant prose and failures fence quiet work', () => {
  const turns = groupHistoryTurns(
    [
      wake('a', 1),
      wake('b', 2),
      row('steer', 'b', 'user'),
      wake('c', 3),
      wake('d', 4),
      wake('e', 5),
      row('body', 'f'),
      wake('g', 6),
      row('error', 'h', 'failure'),
      wake('i', 7),
    ],
    new Map([['d', [{ key: 'baka/1/1', part: 'baka/1', at: 100, text: 'Reply' }]]]),
  );
  const rows = groupBakaActivity(turns, new Set(), new Set());
  assert.deepEqual(
    rows.map((t) => t.quiet?.tools ?? t.key),
    [3, 'steer', 7, 'baka/1/1', 'e', 'body', 'g', 'error', 'i'],
  );
  assert.equal(rows[3].baka?.text, 'Reply');
});

test('Baka uses folded totals instead of groups and counts tool calls, not paired results', () => {
  const folded = wake('a', 5);
  Object.assign(folded.first, { foldedWork: { tools: 2, messages: 1, thoughts: 1 } });
  const call = row('call', 'b'),
    result = row('result', 'b', 'tool_result');
  for (const item of [call, result])
    Object.assign(item.first, { tool: { call: {}, toolUseId: 'tool' } });
  const [group] = groupBakaActivity(
    groupHistoryTurns([folded, call, result]),
    new Set(),
    new Set(),
  );
  assert.equal(group.quiet?.tools, 3);
  assert.equal(group.quiet?.messages, 1);
  assert.equal(group.quiet?.totalMs, 8000);
});

test('a silent history slice does not split wakes; a late publication does', () => {
  const silent = row('silent', 's');
  silent.text = '';
  const rows = [wake('a', 1), silent, wake('b', 2)];
  const [run] = groupBakaActivity(groupHistoryTurns(rows), new Set(), new Set());
  assert.equal(run.quiet?.updates, 2);
  const reply = { key: 'baka/1/2', part: 'baka/2', at: 200, text: 'A new reply' };
  const updated = groupHistoryTurns(rows, new Map([['s', [reply]]]));
  const keys = new Set([run.key]);
  assert.deepEqual(
    groupBakaActivity(updated, keys, keys).map((t) => t.key),
    ['a', reply.key, 'b'],
  );
});

test('loading earlier work in the anchor turn keeps an open run and refreshes totals', () => {
  const rows = [wake('a', 2), wake('b', 1)];
  const [run] = groupBakaActivity(groupHistoryTurns(rows), new Set(), new Set());
  const open = new Set([run.key]);
  const earlier = wake('earlier', 3);
  earlier.first.turnId = 'a';
  const [updated, first, second] = groupBakaActivity(
    groupHistoryTurns([earlier, ...rows]),
    open,
    open,
  );
  assert.equal(updated.key, run.key);
  assert.equal(updated.quiet?.tools, 6);
  assert.deepEqual([first.activityKey, second.activityKey], ['earlier', 'b']);
});

test('work updates anchor Baka replies without showing a user message or filtering literal user text', () => {
  const text = '<work_facts_delta>';
  const event = row('update', '1', 'user');
  const first = { ...event.first, origin: { kind: 'work_facts_delta' } as const };
  const publication = { key: 'reply', part: 'baka/1', at: 100, text: 'Ready' };
  const turns = groupHistoryTurns(
    [{ ...event, first, last: first }, row(text, '2', 'user')],
    new Map([['1', [publication]]]),
  );
  assert.deepEqual(
    turns.map((turn) => [turn.role, turn.key]),
    [
      ['assistant', 'reply'],
      ['user', text],
    ],
  );
  assert.equal(turns[0].baka, publication);
});

test('a normal scheduled activity with no tools or thoughts keeps its only prompt on expansion', () => {
  const [turn] = groupHistoryTurns([wake('scheduled', 0)]);
  assert.deepEqual(turn.groups[0].work, { tools: 0, messages: 1, thoughts: 0 });
  const prompt = row('Prepare the daily report', 'scheduled', 'user');
  Object.assign(prompt.first, {
    field: 'body',
    origin: { kind: 'automation', automationId: 'daily', title: 'Daily report' },
  });
  assert.equal(activityIncludesBodyRow(prompt, false), true);
  assert.equal(activityIncludesBodyRow(prompt, true), false);
});

test('Baka chat isolates host automation control wakes while keeping reminders, literal user quotes, and session/cross_root messages', () => {
  const triggerText =
    '[Trigger context]\nSummary: [[9263,"review",["PRR_1:2027-01-01T01:12:13Z"]]]\nData: {"pr":9263}';
  const automation = row('auto-wake', 't-auto', 'user');
  automation.text = triggerText;
  const autoFirst = {
    ...automation.first,
    origin: { kind: 'automation', automationId: 'a-9263', title: 'PR watch' } as const,
  };
  const quietWake = row('auto-quiet', 't-quiet', 'user');
  quietWake.text = triggerText;
  const quietFirst = {
    ...quietWake.first,
    origin: { kind: 'automation', automationId: 'a-9263', title: 'PR watch' } as const,
    foldedWork: { tools: 1, messages: 1, thoughts: 0 },
  };
  const snapshotAuto = row('snap-auto', 't-snap', 'user');
  snapshotAuto.text = triggerText;
  const snapAutoFirst = {
    ...snapshotAuto.first,
    position: {
      kind: 'snapshot' as const,
      path: [],
      snapshot: 'snap-1',
      sequence: 1,
      fact: 'f',
      itemIndex: 0,
    },
    origin: { kind: 'automation', automationId: 'a-9263', title: 'PR watch' } as const,
  };
  const literalUser = row('human-same-text', 't-human', 'user');
  literalUser.text = triggerText;
  const literalFirst = {
    ...literalUser.first,
    quotes: [{ text: 'Quoted reply excerpt', label: 'Baka', sourceMessageId: 'baka/1' }],
  };
  const sessionSender = row('session-msg', 't-session', 'user');
  sessionSender.text = 'Peer agent update';
  const sessionFirst = {
    ...sessionSender.first,
    origin: {
      kind: 'session',
      execution: { sessionId: 'peer-1', turnId: 'pt-1', runId: 'pr-1' },
    } as const,
  };
  const crossRootFirst = {
    ...row('cr-msg', 't-cr', 'user').first,
    origin: { kind: 'cross_root', rootId: 'r-1', sessionId: 's-1', hopCount: 1 } as const,
  };
  const reminder = { key: 'baka/1/1', part: 'baka/1', text: 'PR #9263 received a new review.' };

  const turns = groupHistoryTurns(
    [
      { ...automation, first: autoFirst, last: autoFirst },
      { ...quietWake, first: quietFirst, last: quietFirst },
      { ...snapshotAuto, first: snapAutoFirst, last: snapAutoFirst },
      { ...literalUser, first: literalFirst, last: literalFirst },
      { ...sessionSender, first: sessionFirst, last: sessionFirst },
    ],
    new Map([['t-auto', [reminder]]]),
    { bakaChat: true },
  );

  assert.deepEqual(
    turns.map((turn) => [turn.role, turn.key, turn.baka?.text ?? turn.bodies[0]?.text ?? null]),
    [
      ['assistant', 'baka/1/1', 'PR #9263 received a new review.'],
      ['assistant', 'auto-quiet/folded', null],
      ['user', 'human-same-text', triggerText],
      ['user', 'session-msg', 'Peer agent update'],
    ],
  );
  assert.equal(turns[1].folded?.foldedWork?.tools, 1);
  assert.equal(turns[2].quotes?.[0]?.text, 'Quoted reply excerpt');

  assert.equal(activityIncludesBodyRow({ first: autoFirst }, true), false);
  assert.equal(activityIncludesBodyRow({ first: snapAutoFirst }, true), false);
  assert.equal(activityIncludesBodyRow({ first: { ...row('a', '1').first } }, true), true);
  assert.equal(activityIncludesBodyRow({ first: sessionFirst }, true), true);
  assert.equal(activityIncludesBodyRow({ first: crossRootFirst }, true), true);
  assert.equal(
    activityIncludesBodyRow(
      {
        first: {
          ...row('r', '1', 'user').first,
          origin: { kind: 'session_completion', sessionId: 'w-1', messageId: 'm-1' },
        },
      },
      true,
    ),
    true,
  );
});

test('opening a quiet tail looks past activity but stops on conversation or its page budget', () => {
  const wakes = Array.from({ length: 6 }, (_, i) => wake(String(i), 1));
  const activity = groupHistoryTurns(wakes);
  const summary = groupBakaActivity(activity, new Set(), new Set());
  assert.equal(summary.length, 1);
  assert.equal(summary[0].quiet?.updates, 6);
  assert.equal(needsOpeningPage(summary, 0), true);
  assert.equal(needsOpeningPage(activity, 1), true);
  const control = row('wake', 'w', 'user');
  Object.assign(control.first, { origin: { kind: 'baka_worker', sessionId: 'worker' } });
  const hidden = groupHistoryTurns([control], undefined, { bakaChat: true });
  assert.equal(hidden.length, 0);
  assert.equal(needsOpeningPage(hidden, 2), true);
  assert.equal(needsOpeningPage(summary, 4), false);
  for (const message of [
    row('prompt', 'p', 'user'),
    row('reply', 'r'),
    row('error', 'e', 'failure'),
  ]) {
    assert.equal(needsOpeningPage(groupHistoryTurns([message, ...wakes]), 1), false);
  }
  const publications = new Map([['0', [{ key: 'reply', part: 'baka/1', text: 'Published' }]]]);
  const published = groupBakaActivity(groupHistoryTurns(wakes, publications), new Set(), new Set());
  assert.equal(needsOpeningPage(published, 1), false);
});

test('a user seek releases the opening page synchronously without refunding its budget', () => {
  const pages = createOpeningPages();
  const opening = pages.next(1, []);
  assert.ok(opening);
  let busy = true;
  opening.addEventListener('abort', () => {
    busy = false;
  });
  pages.preempt();
  assert.equal(busy, false);
  for (let n = 0; n < 3; n++) assert.equal(pages.next(1, [])?.aborted, false);
  assert.equal(pages.next(1, []), undefined);
  assert.equal(pages.next(2, [])?.aborted, false);
});

test('the loaded question index follows human rows across Baka grouping and page boundaries', () => {
  function input(key: string, fields: Partial<HistoryRow['first']> = {}): HistoryRow {
    const message = row(key, key, 'user');
    const first = { ...message.first, offset: 0, field: 'body' as const, ...fields };
    return { ...message, first, last: first };
  }
  const rows = [
    input('partial', { offset: 12 }),
    input('wake', { origin: { kind: 'baka_worker', sessionId: 'worker' } }),
    input('scheduled', { origin: { kind: 'automation', automationId: 'a', title: 'daily' } }),
    input('<work_facts_delta>'),
    row('reply', 'reply'),
    {
      ...input('file', {
        attachments: [{ name: '草图.png', kind: 'image', bytes: 32, mimeType: 'image/png' }],
      }),
      text: '',
    },
  ];
  const turns = groupHistoryTurns(rows);
  for (const list of [turns, groupBakaActivity(turns, new Set(), new Set())]) {
    assert.equal(hasRailPrompts(list), false);
    assert.equal(hasRailPrompts([...list, ...groupHistoryTurns([input('third')])]), true);
    const entries = promptEntries(list, 'Question');
    assert.deepEqual(
      entries.map(({ label }) => label),
      ['<work_facts_delta>', '草图.png'],
    );
    assert.deepEqual(
      entries.map(({ index }) => list[index].key),
      ['<work_facts_delta>', 'file'],
    );
  }
});

test('the reading cursor stays on its prompt through replies and earlier page insertion', () => {
  const entries = [2, 6, 9].map((index) => ({ key: String(index), label: 'question', index }));
  assert.equal(promptAt(entries, 1), -1);
  assert.equal(promptAt(entries, 2), 0);
  assert.equal(promptAt(entries, 8), 1);
  assert.equal(promptAt(entries, 100), 2);
  const earlier = { key: 'before', index: 0, label: 'earlier' };
  const prepended = [earlier, ...entries.map((item) => ({ ...item, index: item.index + 4 }))];
  assert.equal(prepended[promptAt(prepended, 12)].key, entries[promptAt(entries, 8)].key);
});

test('a selected question can advance while the entire chat stays visible', () => {
  const entries = ['first', 'second', 'third'].map((key, index) => ({ key, index, label: key }));
  const current = (key?: string) => promptAt(entries, promptReadingRow(entries, key));
  const second = entries[current() + 1];
  assert.equal(second.key, 'second');
  assert.equal(entries[current(second.key) + 1].key, 'third');
  assert.equal(entries[current(second.key) - 1].key, 'first');
  assert.equal(promptReadingRow(entries.slice(2), second.key), 2);
  assert.equal(
    promptReadingRow(
      entries.map((row) => ({ ...row, index: row.index + 8 })),
      second.key,
    ),
    9,
  );
});
