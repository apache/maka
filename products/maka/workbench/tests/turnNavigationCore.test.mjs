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
  bakaOutlineSources,
  bakaRowOutputSources,
  bakaTurnRowKey,
  parseBakaTurnRowKey,
} from '../app/bakaTranscriptCore.ts';
import { HistoryRows, hasCompleteBody } from '../app/history.ts';
import {
  applyLandmarkResponse,
  beginLandmarkRequest,
  bakaNavigationCardReply,
  bakaReplyNavigationLabel,
  buildTurnNavigationItems,
  createLandmarkRefreshState,
  failLandmarkRequest,
  historyEndZone,
  navigationHistoryPosition,
  resolveLoadedNavigationAnchorKey,
  resolveNavigationPreviewSync,
} from '../app/turnNavigationCore.ts';

const livePos = (sequence, itemIndex = 0) => ({
  kind: 'live',
  sequence,
  fact: `fact-${sequence}`,
  itemIndex,
});

const orderOf = (sequence, itemIndex = 0) => ({
  path: [sequence],
  itemIndex,
});

function makeRow({
  sequence,
  turnId,
  role = 'user',
  field = 'body',
  text = '',
  origin,
  offset = 0,
  itemIndex = 0,
}) {
  const position = livePos(sequence, itemIndex);
  return {
    key: `row-${sequence}-${field}-${itemIndex}`,
    messageId: `msg-${sequence}`,
    turnId,
    role,
    field,
    text,
    position,
    order: orderOf(sequence, itemIndex),
    fragments: [{ offset, text }],
    ...(origin !== undefined ? { origin } : {}),
  };
}

function makeBakaMsg({ sequence, turnId, text = '', attachments, at = 1_700_000_000_000 }) {
  return {
    sequence,
    messageId: `baka-msg-${sequence}`,
    index: 0,
    text,
    ...(attachments ? { attachments } : {}),
    at,
    ...(turnId !== undefined ? { turnId } : {}),
  };
}

function makeLandmark({ sequence, turnId, label, origin }) {
  const position = livePos(sequence);
  return {
    turnId,
    importedTurn: null,
    order: orderOf(sequence),
    position,
    lastPosition: position,
    label,
    ...(origin !== undefined ? { origin } : {}),
  };
}

test('stars survive paging past 64 sampled turns, including SessionSend, without duplicate marks', () => {
  const landmark = (n, origin) =>
    makeLandmark({ sequence: n * 10, turnId: 't' + n, label: 'Question ' + n, origin });
  const reply = (n) => ({
    ...landmark(n),
    position: livePos(n * 10 + 1),
    order: orderOf(n * 10 + 1),
    label: 'Answer ' + n,
  });
  const source = { kind: 'session_send' };
  const items = Array.from({ length: 64 }, (_, i) =>
    landmark(i * 2 + 1, i === 1 ? source : undefined),
  );
  const input = {
    landmarks: { through: 1300, items },
    starred: new Map([1, 2, 3].map((n) => ['t' + n, reply(n)])),
    userRows: [],
    bakaView: 'ordinary',
  };
  for (const reading of ['chat', 'trajectory']) {
    const rail = buildTurnNavigationItems({ ...input, reading });
    assert.equal(rail.length, 65);
    assert.deepEqual(
      rail.slice(0, 4).map((item) => item.turnKey),
      ['t1', 't2', 't3', 't5'],
    );
    assert.equal(rail[0].label, 'Question 1');
    assert.deepEqual(navigationHistoryPosition(rail[1]).position, reply(2).position);
    assert.equal(resolveNavigationPreviewSync(rail[2]), 'Answer 3');
  }
  const loaded = buildTurnNavigationItems({
    ...input,
    userRows: [makeRow({ sequence: 20, turnId: 't2', text: 'Question 2' })],
  });
  assert.equal(loaded.length, 65);
  assert.equal(loaded[1].label, 'Question 2');
  for (const bakaView of ['baka', 'unknown']) {
    const rail = buildTurnNavigationItems({ ...input, bakaView });
    assert.equal(
      rail.some((item) => item.turnKey === 't2'),
      false,
    );
  }
});

test('Latest hides before scrolling back into the automatic follow range', () => {
  assert.equal(historyEndZone(240), 'showLatest');
  assert.equal(historyEndZone(140), 'showLatest');
  assert.equal(historyEndZone(139.5), 'away');
  assert.equal(historyEndZone(25), 'away');
  assert.equal(historyEndZone(24), 'near');
  assert.equal(historyEndZone(0), 'near');
});

test('only contiguous, complete UTF-8 history windows can supply a whole message', () => {
  const fragments = [
    { offset: 0, text: '查' },
    { offset: 3, text: '🧪' },
    { offset: 7, text: 'x' },
  ];
  for (let mask = 0; mask < 8; mask++) {
    const parts = fragments.filter((_, i) => mask & (1 << i));
    const row = { text: parts.map((part) => part.text).join(''), totalBytes: 8, fragments: parts };
    assert.equal(hasCompleteBody(row), mask === 7);
  }
});

test('a turn accepts ordered pages without rescanning its prefix and still handles gaps and edits', () => {
  const history = new HistoryRows();
  const row = (sequence) => makeRow({ sequence, turnId: 't', role: 'assistant' });
  let reads = 0;
  const rows = Array.from({ length: 256 }, (_, i) => {
    const item = row(2 * i);
    return {
      ...item,
      get order() {
        reads++;
        return item.order;
      },
    };
  });
  for (let i = 0; i < rows.length; i += 8) history.put(rows.slice(i, i + 8));
  assert.ok(reads < rows.length * 32, `ordered pages read row order ${reads} times`);
  const edited = { ...row(2), text: 'edited' };
  history.put([row(1), edited]);
  assert.deepEqual(history.byTurn.get('t'), [rows[0], row(1), edited, ...rows.slice(2)]);
});

test('synchronous human turn with SendUser reply produces a single non-duplicate item', () => {
  const history = new HistoryRows();
  history.put([
    makeRow({ sequence: 10, turnId: 't-human', text: '帮我总结一下今天的进度' }),
    makeRow({
      sequence: 11,
      turnId: 't-human',
      role: 'assistant',
      text: 'internal reasoning',
    }),
  ]);
  const bakaTurns = new Map([
    ['t-human', [makeBakaMsg({ sequence: 1, turnId: 't-human', text: '今天的进度如下……' })]],
  ]);

  const items = buildTurnNavigationItems({
    landmarks: {
      through: 11,
      items: [makeLandmark({ sequence: 10, turnId: 't-human', label: '帮我总结一下今天的进度' })],
    },
    userRows: history.userRows.values(),
    rowsByTurn: history.byTurn,
    bakaView: 'baka',
    bakaMessagesForTurn: (turnKey) => bakaTurns.get(turnKey) ?? [],
  });

  assert.equal(items.length, 1);
  assert.equal(items[0].turnKey, 't-human');
  assert.equal(items[0].label, '帮我总结一下今天的进度');
  assert.equal(items[0].bakaReply, undefined);
  assert.equal(bakaNavigationCardReply(items[0], bakaTurns.get('t-human')), '今天的进度如下……');
});

test('async session_completion turn with visible SendUser enters rail without exposing host prompt', () => {
  const hostWakePrompt =
    '[消息来源（Host 提供）：{"kind":"session_completion","sessionId":"worker-1","messageId":"m-9"}]\n后台任务已完成，请向用户汇报。';
  const history = new HistoryRows();
  history.put([
    makeRow({ sequence: 10, turnId: 't-human', text: '帮我跑一下深度调研' }),
    makeRow({
      sequence: 20,
      turnId: 't-async',
      text: hostWakePrompt,
      origin: { kind: 'session_completion', sessionId: 'worker-1', messageId: 'm-9' },
    }),
  ]);
  const asyncMessages = [
    makeBakaMsg({
      sequence: 2,
      turnId: 't-async',
      text: '## 调研结论\n\n已完成三项核心指标排查并整理了建议。',
    }),
  ];
  const bakaTurns = new Map([
    ['t-human', [makeBakaMsg({ sequence: 1, turnId: 't-human', text: '已派工，稍后汇报。' })]],
    ['t-async', asyncMessages],
  ]);

  const items = buildTurnNavigationItems({
    landmarks: { through: 20, items: [] },
    userRows: history.userRows.values(),
    rowsByTurn: history.byTurn,
    bakaView: 'baka',
    bakaMessagesForTurn: (turnKey) => bakaTurns.get(turnKey) ?? [],
  });

  assert.deepEqual(
    items.map((item) => item.turnKey),
    ['t-human', 't-async'],
  );
  const asyncItem = items[1];
  assert.equal(asyncItem.bakaReply, true);
  assert.equal(asyncItem.label, '## 调研结论 已完成三项核心指标排查并整理了建议。');
  assert.ok(!asyncItem.label.includes('消息来源'));
  assert.ok(!asyncItem.label.includes('session_completion'));

  // Hover preview must never leak the raw wake-up prompt from userRows.
  const loadedOriginRow = [...history.userRows.values()].find((row) => row.turnId === 't-async');
  assert.equal(resolveNavigationPreviewSync(asyncItem, loadedOriginRow), asyncItem.label);
  // Hover secondary reply is omitted for standalone baka report items to prevent duplicate copy.
  assert.equal(bakaNavigationCardReply(asyncItem, asyncMessages), undefined);
  // Outline sources stay wired for Markdown chapter extraction.
  assert.deepEqual(bakaOutlineSources(asyncMessages), [
    {
      keyPrefix: '2:',
      text: '## 调研结论\n\n已完成三项核心指标排查并整理了建议。',
      streaming: false,
    },
  ]);
});

test('silent system wake-up turns without SendUser are strictly filtered out', () => {
  const history = new HistoryRows();
  history.put([
    makeRow({ sequence: 10, turnId: 't-human', text: '开始监控' }),
    makeRow({
      sequence: 20,
      turnId: 't-silent-completion',
      text: '[消息来源（Host 提供）：{"kind":"session_completion"}]',
      origin: { kind: 'session_completion', sessionId: 'worker-2', messageId: 'm-2' },
    }),
    makeRow({
      sequence: 30,
      turnId: 't-silent-automation',
      text: '定时巡检触发，无异常则静默 sleep',
      origin: { kind: 'automation', automationId: 'auto-1', title: '巡检' },
    }),
    makeRow({
      sequence: 40,
      turnId: 't-silent-worker',
      text: 'worker ping',
      origin: { kind: 'baka_worker', sessionId: 'worker-3' },
    }),
  ]);

  const items = buildTurnNavigationItems({
    landmarks: { through: 40, items: [] },
    userRows: history.userRows.values(),
    rowsByTurn: history.byTurn,
    bakaView: 'baka',
    bakaMessagesForTurn: () => [],
  });

  assert.deepEqual(
    items.map((item) => item.turnKey),
    ['t-human'],
  );
});

test('scheduled automation and interleaved turns preserve strict chronological HistoryOrder', () => {
  const history = new HistoryRows();
  history.put([
    makeRow({ sequence: 10, turnId: 't-1-human', text: '启动两个异步任务' }),
    makeRow({
      sequence: 20,
      turnId: 't-2-silent',
      text: 'silent wake',
      origin: { kind: 'session_completion', sessionId: 'w-silent', messageId: 'm-0' },
    }),
    makeRow({
      sequence: 30,
      turnId: 't-3-automation',
      text: '[消息来源（Host 提供）：{"kind":"automation","automationId":"a-1","title":"晨报"}]',
      origin: { kind: 'automation', automationId: 'a-1', title: '晨报' },
    }),
    makeRow({ sequence: 40, turnId: 't-4-human', text: '收到，继续盯一下构建' }),
    makeRow({
      sequence: 50,
      turnId: 't-5-completion',
      text: '[消息来源（Host 提供）：{"kind":"session_completion","sessionId":"w-build","messageId":"m-5"}]',
      origin: { kind: 'session_completion', sessionId: 'w-build', messageId: 'm-5' },
    }),
    makeRow({
      sequence: 60,
      turnId: 't-6-discovery',
      text: 'discovery payload',
      origin: { kind: 'discovery_report', sessionId: 'w-disc' },
    }),
    makeRow({ sequence: 70, turnId: 't-7-human', text: '太好了，谢谢' }),
  ]);

  const bakaTurns = new Map([
    ['t-1-human', [makeBakaMsg({ sequence: 1, turnId: 't-1-human', text: '好的，已启动。' })]],
    [
      't-3-automation',
      [makeBakaMsg({ sequence: 2, turnId: 't-3-automation', text: '每日晨报：一切正常' })],
    ],
    [
      't-5-completion',
      [makeBakaMsg({ sequence: 3, turnId: 't-5-completion', text: '构建已全部通过' })],
    ],
    [
      't-6-discovery',
      [makeBakaMsg({ sequence: 4, turnId: 't-6-discovery', text: '发现一条新告警' })],
    ],
  ]);

  // Include an older landmark before sequence 10 to verify interleaving with landmarks too.
  const items = buildTurnNavigationItems({
    landmarks: {
      through: 40,
      items: [
        makeLandmark({ sequence: 5, turnId: 't-0-old-landmark', label: '最早的历史提问' }),
        makeLandmark({ sequence: 10, turnId: 't-1-human', label: '启动两个异步任务' }),
      ],
    },
    userRows: history.userRows.values(),
    rowsByTurn: history.byTurn,
    bakaView: 'baka',
    bakaMessagesForTurn: (turnKey) => bakaTurns.get(turnKey) ?? [],
  });

  assert.deepEqual(
    items.map((item) => ({
      turnKey: item.turnKey,
      bakaReply: Boolean(item.bakaReply),
      label: item.label,
    })),
    [
      { turnKey: 't-0-old-landmark', bakaReply: false, label: '最早的历史提问' },
      { turnKey: 't-1-human', bakaReply: false, label: '启动两个异步任务' },
      { turnKey: 't-3-automation', bakaReply: true, label: '每日晨报：一切正常' },
      { turnKey: 't-4-human', bakaReply: false, label: '收到，继续盯一下构建' },
      { turnKey: 't-5-completion', bakaReply: true, label: '构建已全部通过' },
      { turnKey: 't-6-discovery', bakaReply: true, label: '发现一条新告警' },
      { turnKey: 't-7-human', bakaReply: false, label: '太好了，谢谢' },
    ],
  );
});

test('non-Baka views (ordinary and unknown) have zero behavior change and ignore baka turns', () => {
  const history = new HistoryRows();
  history.put([
    makeRow({ sequence: 10, turnId: 't-human', text: '普通会话提问' }),
    makeRow({
      sequence: 20,
      turnId: 't-async',
      text: '[消息来源（Host 提供）：{"kind":"automation"}]',
      origin: { kind: 'automation', automationId: 'a-1', title: '任务' },
    }),
  ]);
  let queriedBaka = false;
  for (const view of ['ordinary', 'unknown']) {
    const items = buildTurnNavigationItems({
      landmarks: { through: 20, items: [] },
      userRows: history.userRows.values(),
      rowsByTurn: history.byTurn,
      bakaView: view,
      bakaMessagesForTurn: () => {
        queriedBaka = true;
        return [makeBakaMsg({ sequence: 1, turnId: 't-async', text: '不应出现' })];
      },
    });
    assert.deepEqual(
      items.map((item) => item.turnKey),
      ['t-human'],
    );
    assert.equal(items[0].bakaReply, undefined);
  }
  assert.equal(queriedBaka, false);
});

test('handles unattached BakaMessages, off-page outbox turns, partial turns, and attachment-only replies safely', () => {
  const history = new HistoryRows();
  // Partial turn at a page boundary: no user row loaded, only assistant body row.
  history.put([
    makeRow({
      sequence: 35,
      turnId: 't-partial',
      role: 'assistant',
      field: 'body',
      text: 'internal assistant text',
    }),
  ]);

  const bakaTurns = new Map([
    ['', [makeBakaMsg({ sequence: 1, text: 'unattached without turnId' })]],
    ['t-offpage', [makeBakaMsg({ sequence: 2, turnId: 't-offpage', text: 'older page reply' })]],
    [
      't-partial',
      [
        makeBakaMsg({ sequence: 3, turnId: 't-partial', text: '早期进度' }),
        makeBakaMsg({
          sequence: 4,
          turnId: 't-partial',
          text: '   ',
          attachments: [{ name: 'report.pdf' }, { name: 'chart.png' }],
        }),
      ],
    ],
  ]);

  const rowsByTurn = new Map(history.byTurn);
  // Inject a turn whose rows lack canonical position/order (must be skipped without throwing).
  rowsByTurn.set('t-unanchored', [
    { role: 'user', field: 'body', text: 'live only', turnId: 't-unanchored' },
  ]);
  bakaTurns.set('t-unanchored', [
    makeBakaMsg({ sequence: 5, turnId: 't-unanchored', text: 'unanchored reply' }),
  ]);

  const items = buildTurnNavigationItems({
    landmarks: {
      through: 50,
      items: [makeLandmark({ sequence: 10, turnId: 't-landmark', label: '首页提问' })],
    },
    userRows: history.userRows.values(),
    rowsByTurn,
    bakaView: 'baka',
    bakaMessagesForTurn: (turnKey) => bakaTurns.get(turnKey) ?? [],
  });

  assert.deepEqual(
    items.map((item) => ({
      turnKey: item.turnKey,
      label: item.label,
      bakaReply: Boolean(item.bakaReply),
    })),
    [
      { turnKey: 't-landmark', label: '首页提问', bakaReply: false },
      { turnKey: 't-partial', label: '[report.pdf +1]', bakaReply: true },
    ],
  );
});

test('bakaReplyNavigationLabel falls back to earlier non-empty SendUser message and bounds length', () => {
  const longText = '第一行摘要\n\n' + '细节内容'.repeat(100);
  const bounded = bakaReplyNavigationLabel([
    makeBakaMsg({ sequence: 1, turnId: 't1', text: longText }),
  ]);
  assert.ok(bounded.length <= 240);
  assert.ok(bounded.startsWith('第一行摘要 细节内容'));

  const fallback = bakaReplyNavigationLabel([
    makeBakaMsg({ sequence: 1, turnId: 't2', text: '有效汇报内容' }),
    makeBakaMsg({ sequence: 2, turnId: 't2', text: '   \n  ' }),
  ]);
  assert.equal(fallback, '有效汇报内容');

  assert.equal(bakaReplyNavigationLabel([]), '');
});

test('resolveLoadedNavigationAnchorKey anchors Baka report items directly to baka/<turnKey> bubble', () => {
  const entries = new Map([
    ['msg-10/body', { kind: 'row', key: 'msg-10/body' }],
    ['baka/t-async', { kind: 'baka', key: 'baka/t-async' }],
  ]);

  const humanItem = {
    turnKey: 't-human',
    label: '你好',
    order: orderOf(10),
    anchor: { kind: 'loaded', position: livePos(10) },
  };
  const asyncItem = {
    turnKey: 't-async',
    label: '异步汇报完成',
    order: orderOf(20),
    bakaReply: true,
    anchor: { kind: 'loaded', position: livePos(20) },
  };

  // In Baka Chat, standalone Baka report jumps directly to BakaReply bubble key.
  assert.equal(
    resolveLoadedNavigationAnchorKey({
      item: asyncItem,
      reading: 'chat',
      bakaView: 'baka',
      resolveTrajectoryKey: () => null,
      lookupDisplayEntry: (key) => entries.get(key),
      // Hidden wake-up user row has no visible row entry in chat.
      lookupUserRowKey: () => 'msg-20/body',
    }),
    'baka/t-async',
  );

  // In Baka Chat, human turn still jumps to the human message row.
  assert.equal(
    resolveLoadedNavigationAnchorKey({
      item: humanItem,
      reading: 'chat',
      bakaView: 'baka',
      resolveTrajectoryKey: () => null,
      lookupDisplayEntry: (key) => entries.get(key),
      lookupUserRowKey: () => 'msg-10/body',
    }),
    'msg-10/body',
  );

  // In Trajectory view, both human and async turns resolve to their trajectory turn key.
  assert.equal(
    resolveLoadedNavigationAnchorKey({
      item: asyncItem,
      reading: 'trajectory',
      bakaView: 'baka',
      resolveTrajectoryKey: (turnKey) => `trajectory/turn/${turnKey}`,
      lookupDisplayEntry: (key) => entries.get(key),
      lookupUserRowKey: () => null,
    }),
    'trajectory/turn/t-async',
  );
});

test('landmarks with origin in Baka view keep backend sanitized label before baka.turns() catches up and upgrade once loaded', () => {
  const landmarks = {
    through: 30,
    items: [
      makeLandmark({
        sequence: 10,
        turnId: 't-cold-auto',
        label: '后端清洗摘要（<=96B）',
        origin: { kind: 'automation', automationId: 'a-1', title: '巡检' },
      }),
      makeLandmark({
        sequence: 20,
        turnId: 't-cold-blank',
        label: '',
        origin: { kind: 'session_completion', sessionId: 'w-1', messageId: 'm-1' },
      }),
    ],
  };

  // Before baka.turns() catches up (empty map), cold-history Baka landmarks stay in the rail
  // using the backend-sanitized item.label instead of disappearing.
  const beforeCatchUp = buildTurnNavigationItems({
    landmarks,
    userRows: [],
    rowsByTurn: new Map(),
    bakaView: 'baka',
    bakaMessagesForTurn: () => [],
  });
  assert.deepEqual(
    beforeCatchUp.map((item) => ({
      turnKey: item.turnKey,
      bakaReply: Boolean(item.bakaReply),
      label: item.label,
    })),
    [
      { turnKey: 't-cold-auto', bakaReply: true, label: '后端清洗摘要（<=96B）' },
      { turnKey: 't-cold-blank', bakaReply: true, label: '' },
    ],
  );
  assert.equal(resolveNavigationPreviewSync(beforeCatchUp[0], undefined), '后端清洗摘要（<=96B）');
  assert.equal(resolveNavigationPreviewSync(beforeCatchUp[1], undefined), '');
  assert.deepEqual(navigationHistoryPosition(beforeCatchUp[0]), {
    kind: 'row',
    position: livePos(10),
    field: 'body',
  });

  // Once baka.turns() catches up, the label upgrades seamlessly to the full SendUser summary.
  const bakaTurns = new Map([
    [
      't-cold-auto',
      [makeBakaMsg({ sequence: 1, turnId: 't-cold-auto', text: '定时汇报完整正文摘要' })],
    ],
  ]);
  const afterCatchUp = buildTurnNavigationItems({
    landmarks,
    userRows: [],
    rowsByTurn: new Map(),
    bakaView: 'baka',
    bakaMessagesForTurn: (turnKey) => bakaTurns.get(turnKey) ?? [],
  });
  assert.equal(afterCatchUp[0].label, '定时汇报完整正文摘要');
  assert.equal(afterCatchUp[1].label, '');
});

test('landmarks with origin are unconditionally blocked in unknown and ordinary views', () => {
  const landmarks = {
    through: 30,
    items: [
      makeLandmark({ sequence: 5, turnId: 't-human', label: '人类提问' }),
      makeLandmark({
        sequence: 10,
        turnId: 't-silent',
        label: '[消息来源（Host 提供）：{"kind":"session_completion"}]',
        origin: { kind: 'session_completion', sessionId: 'w-1', messageId: 'm-1' },
      }),
      makeLandmark({
        sequence: 20,
        turnId: 't-auto',
        label: '[消息来源（Host 提供）：{"kind":"automation"}]',
        origin: { kind: 'automation', automationId: 'a-1', title: '巡检' },
      }),
    ],
  };

  for (const bakaView of ['unknown', 'ordinary']) {
    const items = buildTurnNavigationItems({
      landmarks,
      userRows: [],
      rowsByTurn: new Map(),
      bakaView,
      bakaMessagesForTurn: () => [makeBakaMsg({ sequence: 1, turnId: 't-auto', text: '汇报' })],
    });
    assert.deepEqual(
      items.map((item) => item.turnKey),
      ['t-human'],
      `bakaView=${bakaView} must drop origin landmarks`,
    );
  }
});

test('baka turn anchor prefers body and preserves thinking field for Position::Row', () => {
  const bakaTurns = new Map([
    [
      't-thinking-only',
      [makeBakaMsg({ sequence: 1, turnId: 't-thinking-only', text: '仅思考截断页汇报' })],
    ],
    ['t-mixed', [makeBakaMsg({ sequence: 2, turnId: 't-mixed', text: '混合行汇报' })]],
  ]);

  const rowsByTurn = new Map([
    [
      't-thinking-only',
      [
        makeRow({
          sequence: 10,
          turnId: 't-thinking-only',
          role: 'assistant',
          field: 'thinking',
          text: 'internal chain of thought',
        }),
      ],
    ],
    [
      't-mixed',
      [
        makeRow({
          sequence: 31,
          turnId: 't-mixed',
          role: 'assistant',
          field: 'thinking',
          text: 'thought',
        }),
        makeRow({
          sequence: 32,
          turnId: 't-mixed',
          role: 'assistant',
          field: 'body',
          text: 'final body',
        }),
      ],
    ],
  ]);

  const items = buildTurnNavigationItems({
    landmarks: { through: 40, items: [] },
    userRows: [],
    rowsByTurn,
    bakaView: 'baka',
    bakaMessagesForTurn: (turnKey) => bakaTurns.get(turnKey) ?? [],
  });

  assert.deepEqual(
    items.map((item) => ({
      turnKey: item.turnKey,
      position: navigationHistoryPosition(item),
    })),
    [
      {
        turnKey: 't-thinking-only',
        position: { kind: 'row', position: livePos(10), field: 'thinking' },
      },
      {
        turnKey: 't-mixed',
        position: { kind: 'row', position: livePos(32), field: 'body' },
      },
    ],
  );
});

test('cold-history Baka report landmark stays navigable when historyRows resets to another window', () => {
  const bakaTurns = new Map([
    [
      't-old-async',
      [makeBakaMsg({ sequence: 1, turnId: 't-old-async', text: '## 历史异步汇报\n\n详细结论' })],
    ],
  ]);

  // Simulate historyRows cleared/rebuilt on a newer page (t-old-async not in rowsByTurn).
  const items = buildTurnNavigationItems({
    landmarks: {
      through: 200,
      items: [
        makeLandmark({
          sequence: 12,
          turnId: 't-old-async',
          label: '## 历史异步汇报 详细结论',
          origin: { kind: 'session_completion', sessionId: 'worker-old', messageId: 'm-old' },
        }),
        makeLandmark({ sequence: 180, turnId: 't-recent-human', label: '最近的提问' }),
      ],
    },
    userRows: [],
    rowsByTurn: new Map(),
    bakaView: 'baka',
    bakaMessagesForTurn: (turnKey) => bakaTurns.get(turnKey) ?? [],
  });

  assert.deepEqual(
    items.map((item) => ({
      turnKey: item.turnKey,
      anchorKind: item.anchor.kind,
      bakaReply: Boolean(item.bakaReply),
      label: item.label,
    })),
    [
      {
        turnKey: 't-old-async',
        anchorKind: 'landmark',
        bakaReply: true,
        label: '## 历史异步汇报 详细结论',
      },
      {
        turnKey: 't-recent-human',
        anchorKind: 'landmark',
        bakaReply: false,
        label: '最近的提问',
      },
    ],
  );
  assert.deepEqual(navigationHistoryPosition(items[0]), {
    kind: 'row',
    position: livePos(12),
    field: 'body',
  });
});

test('landmark refresh allows same-through refetch on Baka eligibility change and rejects stale in-flight responses', () => {
  const state = createLandmarkRefreshState('baka');

  // Initial fetch at through=200 under archived former-Baka view ('baka').
  const bakaTicket = beginLandmarkRequest(state, 200, 'baka');
  assert.deepEqual(bakaTicket, { generation: 0, eligibility: 'baka', through: 200 });
  // Duplicate request at the same through and eligibility is suppressed.
  assert.equal(beginLandmarkRequest(state, 200, 'baka'), null);

  // User restores archived former Baka A in place -> eligibility flips 'baka' -> 'ordinary'
  // without advancing through (still 200). Must issue a fresh request with bumped generation.
  const restoredTicket = beginLandmarkRequest(state, 200, 'ordinary');
  assert.deepEqual(restoredTicket, { generation: 1, eligibility: 'ordinary', through: 200 });

  // Stale in-flight response from the old 'baka' generation must NOT overwrite restored landmarks.
  assert.equal(applyLandmarkResponse(state, bakaTicket), false);
  // Stale failure from the old generation must NOT reset freshness or report an error.
  assert.equal(failLandmarkRequest(state, bakaTicket), false);

  // Fresh human-only response for generation 1 applies cleanly.
  assert.equal(applyLandmarkResponse(state, restoredTicket), true);
  assert.equal(beginLandmarkRequest(state, 200, 'ordinary'), null);

  // If a newer request fails, freshness rolls back so the same through can retry.
  const newerTicket = beginLandmarkRequest(state, 210, 'ordinary');
  assert.deepEqual(newerTicket, { generation: 1, eligibility: 'ordinary', through: 210 });
  assert.equal(failLandmarkRequest(state, newerTicket), true);
  const retryTicket = beginLandmarkRequest(state, 210, 'ordinary');
  assert.deepEqual(retryTicket, { generation: 1, eligibility: 'ordinary', through: 210 });
  assert.equal(applyLandmarkResponse(state, retryTicket), true);
});

test('buildTurnNavigationItems omits Room-only roomReply landmarks in Baka Chat while preserving SendUser and Trajectory jumps', () => {
  const roomOnlyLandmark = {
    turnId: 't-room-only',
    importedTurn: null,
    order: { path: [10], itemIndex: 0 },
    position: livePos(10),
    lastPosition: livePos(12),
    label: 'Replied in Team Room',
    origin: { kind: 'room', sessionId: 'room-1', messageId: 'rm-1', author: { kind: 'human' } },
    roomReply: { sessionId: 'room-1', messageId: 'rm-reply-1' },
  };
  const roomWithSendUserLandmark = {
    turnId: 't-room-escalated',
    importedTurn: null,
    order: { path: [20], itemIndex: 0 },
    position: livePos(20),
    lastPosition: livePos(24),
    label: 'Escalated in Team Room',
    origin: { kind: 'room', sessionId: 'room-1', messageId: 'rm-2', author: { kind: 'human' } },
    roomReply: { sessionId: 'room-1', messageId: 'rm-reply-2' },
  };
  const directLandmark = {
    turnId: 't-direct',
    importedTurn: null,
    order: { path: [30], itemIndex: 0 },
    position: livePos(30),
    lastPosition: livePos(32),
    label: 'Direct prompt',
    origin: null,
  };
  const bakaMessages = new Map([
    [
      't-room-escalated',
      [
        {
          sequence: 1,
          messageId: 'b1',
          index: 0,
          text: 'Personal alert',
          at: 1,
          turnId: 't-room-escalated',
        },
      ],
    ],
  ]);

  const chatItems = buildTurnNavigationItems({
    landmarks: {
      through: 40,
      items: [roomOnlyLandmark, roomWithSendUserLandmark, directLandmark],
    },
    userRows: [],
    reading: 'chat',
    bakaView: 'baka',
    bakaMessagesForTurn: (turnKey) => bakaMessages.get(turnKey) ?? [],
  });
  assert.deepEqual(
    chatItems.map((item) => ({ turnKey: item.turnKey, label: item.label })),
    [
      { turnKey: 't-room-escalated', label: 'Personal alert' },
      { turnKey: 't-direct', label: 'Direct prompt' },
    ],
  );

  const trajectoryItems = buildTurnNavigationItems({
    landmarks: {
      through: 40,
      items: [roomOnlyLandmark, roomWithSendUserLandmark, directLandmark],
    },
    userRows: [],
    reading: 'trajectory',
    bakaView: 'baka',
    bakaMessagesForTurn: (turnKey) => bakaMessages.get(turnKey) ?? [],
  });
  assert.deepEqual(
    trajectoryItems.map((item) => item.turnKey),
    ['t-room-only', 't-room-escalated', 't-direct'],
  );
});

test('offscreen Baka reply row keys resolve turnKey and Markdown outline sources without prefix truncation', () => {
  const rowKey = bakaTurnRowKey('turn-42');
  assert.equal(rowKey, 'baka/turn-42');
  assert.equal(parseBakaTurnRowKey(rowKey), 'turn-42');
  assert.equal(parseBakaTurnRowKey('row-normal-1'), null);

  const byTurn = new Map([
    [
      'turn-42',
      [
        {
          sequence: 7,
          messageId: 'm-7',
          index: 0,
          text: '# Summary\n\n## Next Steps\n\nDone.',
          at: 700,
          turnId: 'turn-42',
        },
      ],
    ],
  ]);

  assert.deepEqual(
    bakaRowOutputSources(rowKey, (turnKey) => byTurn.get(turnKey) ?? []),
    [
      {
        keyPrefix: '7:',
        text: '# Summary\n\n## Next Steps\n\nDone.',
        streaming: false,
      },
    ],
  );
  assert.equal(
    bakaRowOutputSources('row-normal-1', (turnKey) => byTurn.get(turnKey) ?? []),
    null,
  );
});
