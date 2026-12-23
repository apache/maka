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
import { botOutlineSources } from '../app/botTranscriptCore.ts';
import { HistoryRows, hasCompleteBody } from '../app/history.ts';
import {
  applyLandmarkResponse,
  beginLandmarkRequest,
  botNavigationCardReply,
  botReplyNavigationLabel,
  buildTurnNavigationItems,
  createLandmarkRefreshState,
  failLandmarkRequest,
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

function makeBotMsg({ sequence, turnId, text = '', attachments, at = 1_700_000_000_000 }) {
  return {
    sequence,
    messageId: `bot-msg-${sequence}`,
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
  const botTurns = new Map([
    ['t-human', [makeBotMsg({ sequence: 1, turnId: 't-human', text: '今天的进度如下……' })]],
  ]);

  const items = buildTurnNavigationItems({
    landmarks: {
      through: 11,
      items: [makeLandmark({ sequence: 10, turnId: 't-human', label: '帮我总结一下今天的进度' })],
    },
    userRows: history.userRows.values(),
    rowsByTurn: history.byTurn,
    botView: 'bot',
    botMessagesForTurn: (turnKey) => botTurns.get(turnKey) ?? [],
  });

  assert.equal(items.length, 1);
  assert.equal(items[0].turnKey, 't-human');
  assert.equal(items[0].label, '帮我总结一下今天的进度');
  assert.equal(items[0].botReply, undefined);
  assert.equal(botNavigationCardReply(items[0], botTurns.get('t-human')), '今天的进度如下……');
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
    makeBotMsg({
      sequence: 2,
      turnId: 't-async',
      text: '## 调研结论\n\n已完成三项核心指标排查并整理了建议。',
    }),
  ];
  const botTurns = new Map([
    ['t-human', [makeBotMsg({ sequence: 1, turnId: 't-human', text: '已派工，稍后汇报。' })]],
    ['t-async', asyncMessages],
  ]);

  const items = buildTurnNavigationItems({
    landmarks: { through: 20, items: [] },
    userRows: history.userRows.values(),
    rowsByTurn: history.byTurn,
    botView: 'bot',
    botMessagesForTurn: (turnKey) => botTurns.get(turnKey) ?? [],
  });

  assert.deepEqual(
    items.map((item) => item.turnKey),
    ['t-human', 't-async'],
  );
  const asyncItem = items[1];
  assert.equal(asyncItem.botReply, true);
  assert.equal(asyncItem.label, '## 调研结论 已完成三项核心指标排查并整理了建议。');
  assert.ok(!asyncItem.label.includes('消息来源'));
  assert.ok(!asyncItem.label.includes('session_completion'));

  // Hover preview must never leak the raw wake-up prompt from userRows.
  const loadedOriginRow = [...history.userRows.values()].find((row) => row.turnId === 't-async');
  assert.equal(resolveNavigationPreviewSync(asyncItem, loadedOriginRow), asyncItem.label);
  // Hover secondary reply is omitted for standalone bot report items to prevent duplicate copy.
  assert.equal(botNavigationCardReply(asyncItem, asyncMessages), undefined);
  // Outline sources stay wired for Markdown chapter extraction.
  assert.deepEqual(botOutlineSources(asyncMessages), [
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
      origin: { kind: 'bot_worker', sessionId: 'worker-3' },
    }),
  ]);

  const items = buildTurnNavigationItems({
    landmarks: { through: 40, items: [] },
    userRows: history.userRows.values(),
    rowsByTurn: history.byTurn,
    botView: 'bot',
    botMessagesForTurn: () => [],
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

  const botTurns = new Map([
    ['t-1-human', [makeBotMsg({ sequence: 1, turnId: 't-1-human', text: '好的，已启动。' })]],
    [
      't-3-automation',
      [makeBotMsg({ sequence: 2, turnId: 't-3-automation', text: '每日晨报：一切正常' })],
    ],
    [
      't-5-completion',
      [makeBotMsg({ sequence: 3, turnId: 't-5-completion', text: '构建已全部通过' })],
    ],
    [
      't-6-discovery',
      [makeBotMsg({ sequence: 4, turnId: 't-6-discovery', text: '发现一条新告警' })],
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
    botView: 'bot',
    botMessagesForTurn: (turnKey) => botTurns.get(turnKey) ?? [],
  });

  assert.deepEqual(
    items.map((item) => ({
      turnKey: item.turnKey,
      botReply: Boolean(item.botReply),
      label: item.label,
    })),
    [
      { turnKey: 't-0-old-landmark', botReply: false, label: '最早的历史提问' },
      { turnKey: 't-1-human', botReply: false, label: '启动两个异步任务' },
      { turnKey: 't-3-automation', botReply: true, label: '每日晨报：一切正常' },
      { turnKey: 't-4-human', botReply: false, label: '收到，继续盯一下构建' },
      { turnKey: 't-5-completion', botReply: true, label: '构建已全部通过' },
      { turnKey: 't-6-discovery', botReply: true, label: '发现一条新告警' },
      { turnKey: 't-7-human', botReply: false, label: '太好了，谢谢' },
    ],
  );
});

test('non-Bot views (ordinary and unknown) have zero behavior change and ignore bot turns', () => {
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
  let queriedBot = false;
  for (const view of ['ordinary', 'unknown']) {
    const items = buildTurnNavigationItems({
      landmarks: { through: 20, items: [] },
      userRows: history.userRows.values(),
      rowsByTurn: history.byTurn,
      botView: view,
      botMessagesForTurn: () => {
        queriedBot = true;
        return [makeBotMsg({ sequence: 1, turnId: 't-async', text: '不应出现' })];
      },
    });
    assert.deepEqual(
      items.map((item) => item.turnKey),
      ['t-human'],
    );
    assert.equal(items[0].botReply, undefined);
  }
  assert.equal(queriedBot, false);
});

test('handles unattached BotMessages, off-page outbox turns, partial turns, and attachment-only replies safely', () => {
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

  const botTurns = new Map([
    ['', [makeBotMsg({ sequence: 1, text: 'unattached without turnId' })]],
    ['t-offpage', [makeBotMsg({ sequence: 2, turnId: 't-offpage', text: 'older page reply' })]],
    [
      't-partial',
      [
        makeBotMsg({ sequence: 3, turnId: 't-partial', text: '早期进度' }),
        makeBotMsg({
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
  botTurns.set('t-unanchored', [
    makeBotMsg({ sequence: 5, turnId: 't-unanchored', text: 'unanchored reply' }),
  ]);

  const items = buildTurnNavigationItems({
    landmarks: {
      through: 50,
      items: [makeLandmark({ sequence: 10, turnId: 't-landmark', label: '首页提问' })],
    },
    userRows: history.userRows.values(),
    rowsByTurn,
    botView: 'bot',
    botMessagesForTurn: (turnKey) => botTurns.get(turnKey) ?? [],
  });

  assert.deepEqual(
    items.map((item) => ({
      turnKey: item.turnKey,
      label: item.label,
      botReply: Boolean(item.botReply),
    })),
    [
      { turnKey: 't-landmark', label: '首页提问', botReply: false },
      { turnKey: 't-partial', label: '[report.pdf +1]', botReply: true },
    ],
  );
});

test('botReplyNavigationLabel falls back to earlier non-empty SendUser message and bounds length', () => {
  const longText = '第一行摘要\n\n' + '细节内容'.repeat(100);
  const bounded = botReplyNavigationLabel([
    makeBotMsg({ sequence: 1, turnId: 't1', text: longText }),
  ]);
  assert.ok(bounded.length <= 240);
  assert.ok(bounded.startsWith('第一行摘要 细节内容'));

  const fallback = botReplyNavigationLabel([
    makeBotMsg({ sequence: 1, turnId: 't2', text: '有效汇报内容' }),
    makeBotMsg({ sequence: 2, turnId: 't2', text: '   \n  ' }),
  ]);
  assert.equal(fallback, '有效汇报内容');

  assert.equal(botReplyNavigationLabel([]), '');
});

test('resolveLoadedNavigationAnchorKey anchors Bot report items directly to bot/<turnKey> bubble', () => {
  const entries = new Map([
    ['msg-10/body', { kind: 'row', key: 'msg-10/body' }],
    ['bot/t-async', { kind: 'bot', key: 'bot/t-async' }],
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
    botReply: true,
    anchor: { kind: 'loaded', position: livePos(20) },
  };

  // In Bot Chat, standalone Bot report jumps directly to BotReply bubble key.
  assert.equal(
    resolveLoadedNavigationAnchorKey({
      item: asyncItem,
      reading: 'chat',
      botView: 'bot',
      resolveTrajectoryKey: () => null,
      lookupDisplayEntry: (key) => entries.get(key),
      // Hidden wake-up user row has no visible row entry in chat.
      lookupUserRowKey: () => 'msg-20/body',
    }),
    'bot/t-async',
  );

  // In Bot Chat, human turn still jumps to the human message row.
  assert.equal(
    resolveLoadedNavigationAnchorKey({
      item: humanItem,
      reading: 'chat',
      botView: 'bot',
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
      botView: 'bot',
      resolveTrajectoryKey: (turnKey) => `trajectory/turn/${turnKey}`,
      lookupDisplayEntry: (key) => entries.get(key),
      lookupUserRowKey: () => null,
    }),
    'trajectory/turn/t-async',
  );
});

test('landmarks with origin in Bot view keep backend sanitized label before bot.turns() catches up and upgrade once loaded', () => {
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

  // Before bot.turns() catches up (empty map), cold-history Bot landmarks stay in the rail
  // using the backend-sanitized item.label instead of disappearing.
  const beforeCatchUp = buildTurnNavigationItems({
    landmarks,
    userRows: [],
    rowsByTurn: new Map(),
    botView: 'bot',
    botMessagesForTurn: () => [],
  });
  assert.deepEqual(
    beforeCatchUp.map((item) => ({
      turnKey: item.turnKey,
      botReply: Boolean(item.botReply),
      label: item.label,
    })),
    [
      { turnKey: 't-cold-auto', botReply: true, label: '后端清洗摘要（<=96B）' },
      { turnKey: 't-cold-blank', botReply: true, label: '' },
    ],
  );
  assert.equal(resolveNavigationPreviewSync(beforeCatchUp[0], undefined), '后端清洗摘要（<=96B）');
  assert.equal(resolveNavigationPreviewSync(beforeCatchUp[1], undefined), '');
  assert.deepEqual(navigationHistoryPosition(beforeCatchUp[0]), {
    kind: 'row',
    position: livePos(10),
    field: 'body',
  });

  // Once bot.turns() catches up, the label upgrades seamlessly to the full SendUser summary.
  const botTurns = new Map([
    [
      't-cold-auto',
      [makeBotMsg({ sequence: 1, turnId: 't-cold-auto', text: '定时汇报完整正文摘要' })],
    ],
  ]);
  const afterCatchUp = buildTurnNavigationItems({
    landmarks,
    userRows: [],
    rowsByTurn: new Map(),
    botView: 'bot',
    botMessagesForTurn: (turnKey) => botTurns.get(turnKey) ?? [],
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

  for (const botView of ['unknown', 'ordinary']) {
    const items = buildTurnNavigationItems({
      landmarks,
      userRows: [],
      rowsByTurn: new Map(),
      botView,
      botMessagesForTurn: () => [makeBotMsg({ sequence: 1, turnId: 't-auto', text: '汇报' })],
    });
    assert.deepEqual(
      items.map((item) => item.turnKey),
      ['t-human'],
      `botView=${botView} must drop origin landmarks`,
    );
  }
});

test('bot turn anchor prefers body and preserves thinking field for Position::Row', () => {
  const botTurns = new Map([
    [
      't-thinking-only',
      [makeBotMsg({ sequence: 1, turnId: 't-thinking-only', text: '仅思考截断页汇报' })],
    ],
    ['t-mixed', [makeBotMsg({ sequence: 2, turnId: 't-mixed', text: '混合行汇报' })]],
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
    botView: 'bot',
    botMessagesForTurn: (turnKey) => botTurns.get(turnKey) ?? [],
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

test('cold-history Bot report landmark stays navigable when historyRows resets to another window', () => {
  const botTurns = new Map([
    [
      't-old-async',
      [makeBotMsg({ sequence: 1, turnId: 't-old-async', text: '## 历史异步汇报\n\n详细结论' })],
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
    botView: 'bot',
    botMessagesForTurn: (turnKey) => botTurns.get(turnKey) ?? [],
  });

  assert.deepEqual(
    items.map((item) => ({
      turnKey: item.turnKey,
      anchorKind: item.anchor.kind,
      botReply: Boolean(item.botReply),
      label: item.label,
    })),
    [
      {
        turnKey: 't-old-async',
        anchorKind: 'landmark',
        botReply: true,
        label: '## 历史异步汇报 详细结论',
      },
      {
        turnKey: 't-recent-human',
        anchorKind: 'landmark',
        botReply: false,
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

test('landmark refresh allows same-through refetch on Bot eligibility change and rejects stale in-flight responses', () => {
  const state = createLandmarkRefreshState('bot');

  // Initial fetch at through=200 under archived former-Bot view ('bot').
  const botTicket = beginLandmarkRequest(state, 200, 'bot');
  assert.deepEqual(botTicket, { generation: 0, eligibility: 'bot', through: 200 });
  // Duplicate request at the same through and eligibility is suppressed.
  assert.equal(beginLandmarkRequest(state, 200, 'bot'), null);

  // User restores archived former Bot A in place -> eligibility flips 'bot' -> 'ordinary'
  // without advancing through (still 200). Must issue a fresh request with bumped generation.
  const restoredTicket = beginLandmarkRequest(state, 200, 'ordinary');
  assert.deepEqual(restoredTicket, { generation: 1, eligibility: 'ordinary', through: 200 });

  // Stale in-flight response from the old 'bot' generation must NOT overwrite restored landmarks.
  assert.equal(applyLandmarkResponse(state, botTicket), false);
  // Stale failure from the old generation must NOT reset freshness or report an error.
  assert.equal(failLandmarkRequest(state, botTicket), false);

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

test('buildTurnNavigationItems omits Room-only roomReply landmarks in Bot Chat while preserving SendUser and Trajectory jumps', () => {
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
  const botMessages = new Map([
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
    botView: 'bot',
    botMessagesForTurn: (turnKey) => botMessages.get(turnKey) ?? [],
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
    botView: 'bot',
    botMessagesForTurn: (turnKey) => botMessages.get(turnKey) ?? [],
  });
  assert.deepEqual(
    trajectoryItems.map((item) => item.turnKey),
    ['t-room-only', 't-room-escalated', 't-direct'],
  );
});
