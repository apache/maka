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
  groupLatestIsThought,
  groupLatestToolPresentation,
  groupThought,
  orderProcessRows,
  projectProcessGroups,
  sameProcessRows,
  showTurnSummary,
  turnOutcome,
  turnThought,
  turnWorkFold,
} from '../app/processGroups.ts';
import {
  applyWorkTailThought,
  groupStepsFollowCursor,
  HistoryRows,
  PendingToolSettlements,
  historyFollowPosition,
  historyFollowTail,
  historyRowKey,
  historyRowThrough,
  historyTurnKey,
  isReplyWithActions,
  mergeHistoryPage,
  stableRowId,
} from '../app/history.ts';
import { TranscriptOverlay } from '../app/transcriptOverlay.ts';

const row = (messageId, text, sequence, changes = {}) => ({
  key: messageId,
  messageId,
  text,
  field: 'body',
  role: 'assistant',
  turnId: 'run',
  position: { kind: 'live', sequence, fact: '00000000-0000-4000-8000-000000000003', itemIndex: 0 },
  order: { path: [sequence], itemIndex: 0 },
  ...changes,
});

test('streaming thoughts and tool inputs wait for the history they follow', () => {
  const overlay = new TranscriptOverlay();
  overlay.history(new Map(), 6);
  overlay.page({
    kind: 'cut',
    hostEpoch: 'host',
    runId: 'run',
    turnId: 'turn',
    stepId: 'step',
    attemptId: 'attempt',
    revision: 1,
    dependsOn: 8,
    first: true,
    last: true,
    parts: [
      {
        ordinal: 0,
        messageId: 'thought',
        field: { kind: 'text', textKind: 'thinking' },
        offset: 0,
        totalBytes: 8,
        text: 'Checking',
      },
      {
        messageId: 'input',
        field: { kind: 'tool_input', toolUseId: 'tool', name: 'read', providerExecuted: false },
        offset: 0,
        totalBytes: 2,
        text: '{}',
      },
    ],
  });
  const preview = () => {
    const { rows, tools } = overlay.snapshot();
    return [...rows.map((row) => row.text), ...tools.map((tool) => tool.name)];
  };
  assert.deepEqual(preview(), []);
  overlay.history(new Map(), 8);
  assert.deepEqual(preview(), ['Checking', 'read']);
});

test('committed model text replaces its streaming row before the next tool or model step', () => {
  const overlay = new TranscriptOverlay();
  const step = { stepId: 'step', attemptId: 'attempt' };
  const turn = { runId: 'run', turnId: 'run' };
  const texts = [
    { field: 'thinking', textKind: 'thinking', text: 'Checking the log' },
    { field: 'body', textKind: 'text', text: 'I found the cause.' },
  ];
  const entries = (history = []) => {
    const { rows, tools } = overlay.snapshot();
    const { entries, rowsById } = projectProcessGroups({
      rows: orderProcessRows([...history, ...rows]),
      toolActivity: tools,
      activeTurnId: turn.turnId,
    });
    return entries
      .flatMap((entry) => (entry.kind === 'process' ? entry.rowIds : [entry.rowId]))
      .map((id) => [id, rowsById.get(id).text]);
  };

  overlay.history(new Map(), 1);
  overlay.page({
    kind: 'cut',
    hostEpoch: 'host',
    ...turn,
    ...step,
    revision: 1,
    dependsOn: 1,
    first: true,
    last: true,
    parts: texts.map(({ text, textKind }, ordinal) => ({
      ordinal,
      messageId: `preview-${ordinal}`,
      field: { kind: 'text', textKind },
      offset: 0,
      totalBytes: text.length,
      text,
    })),
  });
  const streaming = entries();
  assert.deepEqual(
    streaming.map(([, text]) => text),
    ['Checking the log', 'I found the cause.'],
  );

  const committed = texts.map(({ field, text }, ordinal) =>
    row(`fact-${ordinal}`, text, ordinal + 2, {
      field,
      modelPart: { ...step, ordinal },
    }),
  );
  overlay.event({
    ...turn,
    sequence: 2,
    fact: { kind: 'part_committed', ...step, messageId: 'fact-0', ordinal: 0 },
  });
  assert.deepEqual(entries(), streaming, 'the watch event alone keeps both text rows visible');

  overlay.history(new Map(committed.map((row) => [stableRowId(row), row])), 3);
  assert.deepEqual(entries(committed), streaming);
  assert.deepEqual(overlay.snapshot().rows, [], 'history takes over even ahead of the watch event');
});

test('a turn has work to fold only beside its final answer', () => {
  const worked = (rows) =>
    projectProcessGroups({ rows, toolActivity: [], activeTurnId: null }).turns.get('run').worked;
  const request = row('request', 'Summarize', 1, { role: 'user' });
  const answer = row('answer', 'Done', 4, { finalOutput: true });
  assert.equal(worked([request, answer]), false);
  assert.equal(worked([request, row('draft', 'Reading first', 2), answer]), true);
  assert.equal(
    worked([request, row('thought', 'Checking', 2, { role: 'thinking', field: 'thinking' })]),
    true,
  );
  assert.equal(worked([request, row('draft', 'Streaming', 2)]), true, 'a running reply is work');
  assert.equal(
    worked([request, row('limit', 'Rate limited', 2, { role: 'failure' }), answer]),
    true,
    'a recovered failure folds away',
  );
});

test('a recorded work group keeps one key and holds the steps read for it', () => {
  const part = (ordinal) => ({ stepId: 'step', attemptId: 'attempt', ordinal });
  const tool = (toolUseId, sequence, call) => ({
    toolUseId,
    call: { position: row('', '', sequence).position, ancestorToolUseIds: [], ...call },
    result: null,
  });
  const message = row('message', 'Looking first.', 1, { modelPart: part(0) });
  const work = row(undefined, '', 2, {
    key: 'work',
    role: 'tool_call',
    modelPart: part(1),
    work: { kinds: [{ kind: 'tool', presentation: null }], tools: 1 },
  });
  const script = row(undefined, '', 2, {
    key: 'script',
    role: 'tool_call',
    modelPart: part(1),
    tool: tool('script', 2, { origin: 'provider', name: 'exec' }),
  });
  const child = row(undefined, '', 3, {
    key: 'child',
    role: 'tool_result',
    tool: tool('child', 3, { origin: 'code_mode', name: 'read', ancestorToolUseIds: ['script'] }),
  });
  const answer = row('answer', 'Done.', 4);
  const groups = (rows) =>
    projectProcessGroups({ rows: orderProcessRows(rows), toolActivity: [], activeTurnId: null })
      .entries.filter((entry) => entry.kind === 'process')
      .map((entry) => [entry.key, entry.rowIds]);

  const preview = row(undefined, 'Checking', undefined, {
    key: 'preview',
    role: 'thinking',
    field: 'thinking',
    position: undefined,
    order: undefined,
    modelPart: part(1),
  });
  const [[live]] = groups([message, preview]);
  assert.deepEqual(groups([message, work, answer]), [[live, []]]);
  assert.deepEqual(groups([answer, child, script, work, message]), [[live, [stableRowId(child)]]]);
  const tooled = { ...work, work: { ...work.work, firstToolUseId: 'running' } };
  const started = projectProcessGroups({
    rows: [message],
    toolActivity: [{ toolUseId: 'running', turnId: 'run', startSequence: 2 }],
    activeTurnId: 'run',
  }).entries.filter((entry) => entry.kind === 'process');
  assert.deepEqual(
    groups([message, tooled]).map(([key]) => key),
    started.map((entry) => entry.key),
  );
  const running = projectProcessGroups({
    rows: orderProcessRows([message, work, answer]),
    toolActivity: [{ toolUseId: 'running', turnId: 'run', startSequence: 2 }],
    activeTurnId: 'run',
  }).entries.filter((entry) => entry.kind === 'process');
  assert.deepEqual(
    running.map((entry) => [entry.key, entry.toolIds]),
    [[live, ['running']]],
  );

  const rows = new HistoryRows();
  const chunk = ({ key, messageId, ...rest }) => ({
    ...rest,
    offset: 0,
    totalBytes: 0,
  });
  const put = (value) =>
    rows.put(mergeHistoryPage([chunk(value)], (key) => rows.byKey.get(key), false, 5));
  put(work);
  put(script);
  put({ ...work, work: { ...work.work, tools: 2 } });
  assert.deepEqual(
    rows.ordered.map((value) => value.work?.tools ?? value.tool.toolUseId),
    [2, 'script'],
  );
});

test('thinking appears in turn work when there is a readable summary', () => {
  const opaque = row('opaque', '', 1, { role: 'thinking', field: 'thinking' });
  const preview = row('preview', '\n ', 2, { role: 'thinking', field: 'thinking' });
  const project = (rows) => projectProcessGroups({ rows, toolActivity: [], activeTurnId: 'run' });

  const hidden = project([opaque, preview]);
  assert.deepEqual(hidden.entries, []);
  assert.equal(hidden.turns.get('run').worked, false);

  const withText = { ...preview, text: '\n Checking the log' };
  assert.equal(sameProcessRows([preview], [withText]), false);
  assert.deepEqual(project([opaque, withText]).entries[0].rowIds, [stableRowId(withText)]);
});

test('work stays open during streamed text and folds when the answer is confirmed', () => {
  const request = row('request', 'Summarize', 1, { role: 'user' });
  const thought = row('thought', 'Checking', 2, { role: 'thinking', field: 'thinking' });
  const answer = row('answer', 'Here', 3);
  const preview = { ...answer, position: undefined, startSequence: 3, order: undefined };
  const project = (rows, options = {}) =>
    projectProcessGroups({
      rows: [request, ...rows],
      toolActivity: [],
      activeTurnId: 'run',
      answerTurnId: 'run',
      ...options,
    }).turns.get('run');
  const chat = (turn) => turnWorkFold(turn, false);

  assert.equal(chat(project([thought, { ...preview, text: '' }])), 'open');
  assert.equal(chat(project([preview])), 'unavailable', 'a direct reply has no work to fold');
  for (const body of [preview, answer]) {
    const turn = project([thought, body]);
    assert.equal(chat(turn), 'open');
    assert.deepEqual(turn.answerOutputIds, [stableRowId(body)], 'keep the streamed answer visible');
    assert.equal(turnWorkFold(turn, true), 'unavailable', 'terminal Chat keeps showing the work');
  }

  const resumed = project([thought, answer], {
    toolActivity: [{ toolUseId: 'read', turnId: 'run', startSequence: 4 }],
  });
  assert.equal(chat(resumed), 'open');
  const nextThought = row('next-thought', '', 4, { role: 'thinking', field: 'thinking' });
  assert.equal(chat(project([thought, answer, nextThought])), 'open');
  assert.equal(chat(project([thought, answer], { answerTurnId: null })), 'open');
  const finalPreview = { ...preview, messageId: 'final-preview', finalAnswer: true };
  assert.equal(chat(project([thought, answer, { ...finalPreview, text: '' }])), 'open');
  const streamingFinal = project([thought, answer, finalPreview]);
  assert.equal(chat(streamingFinal), 'closed');
  assert.equal(turnOutcome(streamingFinal), null, 'the turn is still running');
  assert.deepEqual(streamingFinal.answerOutputIds, [stableRowId(finalPreview)]);
  assert.equal(chat(project([thought, answer, finalPreview, nextThought])), 'open');
  const timing = { startedAt: 1, finished: { outcome: 'completed', at: 5 } };
  const catchingUp = project([{ ...thought, timing }, answer], { activeTurnId: null });
  assert.equal(chat(catchingUp), 'closed');
  assert.deepEqual(catchingUp.answerOutputIds, [stableRowId(answer)]);
  const final = row('final', 'Done', 5, { finalOutput: true });
  const completed = project([thought, answer, final]);
  assert.equal(chat(completed), 'closed');
  assert.equal(turnWorkFold(completed, true), 'closed');
  assert.deepEqual(completed.answerOutputIds, [], 'the earlier text now belongs to the work');
});

test('a direct final reply has no work header, including after history reloads', () => {
  const request = row('request', 'Hi', 1, { role: 'user' });
  const final = row('reply', 'Hello!', 3, { finalOutput: true });
  const completed = { startedAt: 1000, finished: { at: 12000, outcome: 'completed' } };
  const project = (rows, activeTurnId = null) =>
    projectProcessGroups({ rows, toolActivity: [], activeTurnId }).turns.get('run');
  const thought = row('thought', 'Checking', 2, { role: 'thinking', field: 'thinking' });
  const tool = row('call', '', 2, { role: 'tool_call', tool: { toolUseId: 'read' } });
  for (const terminal of [false, true]) {
    assert.equal(showTurnSummary(project([request, final], 'run'), terminal), false);
    assert.equal(
      showTurnSummary(project([{ ...request, timing: completed }, final]), terminal),
      false,
    );
    assert.equal(showTurnSummary(project([request, thought, final]), terminal), true);
    assert.equal(showTurnSummary(project([request, tool, final]), terminal), true);
    for (const outcome of ['failed', 'aborted']) {
      const timing = { ...completed, finished: { ...completed.finished, outcome } };
      assert.equal(showTurnSummary(project([{ ...request, timing }]), terminal), true);
    }
  }
  assert.equal(showTurnSummary(project([request], 'run'), false), true);
});

test('imported replies stay visible while thinking and tool activity fold', () => {
  const imported = (ordinal, text, changes = {}) =>
    row(String(ordinal), text, ordinal, {
      position: {
        kind: 'imported',
        path: [],
        snapshot: 'history',
        messageOrdinal: ordinal,
        partOrdinal: 0,
      },
      importedTurn: 0,
      ...changes,
    });
  const request = imported(0, '测试代号是什么？', { role: 'user' });
  const reply = imported(4, '海星');
  const call = imported(2, '');
  call.tool = { toolUseId: 'lookup', call: { origin: 'imported', position: call.position } };
  const result = imported(3, '', {
    role: 'tool_result',
    tool: { toolUseId: 'lookup', result: { isError: false } },
  });
  const thought = imported(1, '回顾之前的问题', { field: 'thinking' });
  assert.equal(isReplyWithActions(reply), true);
  for (const other of [request, call, result, thought, { ...reply, sourceCitation: true }])
    assert.equal(isReplyWithActions(other), false);
  for (const rows of [
    [request, reply],
    [request, thought, reply],
    [request, thought, call, result, reply],
  ]) {
    const { entries, turns } = projectProcessGroups({ rows, activeTurnId: null, toolActivity: [] });
    const turn = turns.get(historyTurnKey(reply));
    const hasWork = rows.includes(thought) || rows.includes(call);
    const hasTools = rows.includes(call);
    for (const terminal of [false, true]) {
      assert.equal(showTurnSummary(turn, terminal), hasWork);
      assert.equal(turnWorkFold(turn, terminal), hasWork ? 'closed' : 'unavailable');
    }
    const groups = entries.filter((entry) => entry.kind === 'process');
    assert.equal(groups.length, hasWork ? 1 : 0);
    assert.deepEqual(
      groups.flatMap((group) => group.toolIds),
      hasTools ? ['lookup'] : [],
    );
    if (rows.includes(thought)) {
      assert.equal(
        entries.some((entry) => entry.kind === 'message' && entry.rowId === stableRowId(thought)),
        false,
      );
      assert.equal(groups[0].rowIds.includes(stableRowId(thought)), true);
    }
    const answer = entries.find((entry) => entry.rowId === stableRowId(reply));
    assert.equal(answer.kind, 'message');
    assert.equal(answer.processTurnKey, undefined);
  }
});

test('recovered snapshot failures mark only their source-aware turn as having work', () => {
  const failure = row('failed', 'Rate limited', 2, {
    role: 'failure',
    position: {
      kind: 'snapshot',
      path: ['fork'],
      snapshot: 'snapshot',
      sequence: 2,
      fact: '00000000-0000-4000-8000-000000000003',
      itemIndex: 0,
    },
  });
  const projection = projectProcessGroups({
    rows: [failure],
    toolActivity: [],
    activeTurnId: null,
  });
  assert.equal(projection.turns.size, 1);
  assert.equal(projection.turns.get(historyTurnKey(failure)).worked, true);
  assert.equal(projection.turns.has('run'), false);
});

test('expanded group steps keep the chat follow tail and newer streamed text intact', () => {
  const rows = new HistoryRows();
  const chunk = ({ key, ...rest }) => ({ ...rest, offset: 0, totalBytes: rest.text.length });
  const put = (items, through) =>
    rows.put(mergeHistoryPage(items, (key) => rows.byKey.get(key), false, through));

  const work = row(undefined, '', 2, {
    role: 'thinking',
    field: 'thinking',
    work: {
      end: { position: row('', '', 3).position, field: 'thinking', offset: 0 },
      last: { kind: 'thought' },
      firstToolUseId: null,
      lastCall: null,
      kinds: [{ kind: 'thought' }],
      thoughts: 1,
      tools: 0,
      messages: 0,
      imageCount: 0,
      images: [],
    },
  });
  const thought = row('ext-thought', 'First.', 3, { role: 'thinking', field: 'thinking' });
  put([chunk(work), chunk(thought)], 3);
  assert.equal(historyFollowTail(rows.ordered, 'chat')?.work?.thoughts, 1);

  put([chunk({ ...thought, text: 'First. Second.' })], 5);
  put([chunk({ ...thought, text: 'First.' })], 4);
  assert.equal(rows.byMessage.get('ext-thought/thinking').text, 'First. Second.');
});

test('a row opened during refresh is read at a fence that contains it', () => {
  const oldFence = 11;
  const position = {
    kind: 'live',
    sequence: 12,
    fact: '00000000-0000-4000-8000-000000000012',
    itemIndex: 0,
  };
  const [admission] = mergeHistoryPage(
    [
      {
        position,
        order: { path: [position.sequence], itemIndex: 0 },
        field: 'body',
        role: 'user',
        messageId: 'completion',
        offset: 0,
        totalBytes: 0,
        text: '',
      },
    ],
    () => undefined,
    false,
    12,
  );
  assert.equal(historyRowThrough(admission, oldFence), 12);
  assert.equal(historyRowThrough(admission, 34), 34);
});

test('reverse-paging a group whose first tool finishes in the tail page keeps one group key', () => {
  const rows = new HistoryRows();
  const chunk = ({ key, ...rest }) => ({ ...rest, offset: 0, totalBytes: rest.text.length });
  const put = (items, through, prepend = false) =>
    rows.put(mergeHistoryPage(items, (key) => rows.byKey.get(key), prepend, through));

  const execCallPos = row('', '', 1).position;
  const childCallPos = row('', '', 80).position;
  const work = row(undefined, '', 1, {
    role: 'tool_call',
    field: 'body',
    work: {
      end: { position: row('', '', 101).position, field: 'body', offset: 0 },
      last: { kind: 'tool', presentation: null },
      firstToolUseId: 'exec-1',
      lastCall: null,
      kinds: [{ kind: 'tool', presentation: null }],
      thoughts: 0,
      tools: 100,
      messages: 0,
      imageCount: 0,
      images: [],
    },
  });
  put([chunk(work)], 101);
  const collapsed = projectProcessGroups({
    rows: rows.ordered,
    toolActivity: [],
    activeTurnId: 'run',
  });
  const initialKey = collapsed.entries[0].key;

  const child = row('child-80', '', 80, {
    role: 'tool_call',
    field: 'body',
    tool: {
      toolUseId: 'child-80',
      call: {
        position: childCallPos,
        name: 'Read',
        origin: 'code_mode',
        ancestorToolUseIds: ['exec-1'],
        presentation: null,
      },
      result: { position: row('', '', 81).position, isError: false, image: false },
    },
  });
  const execResult = row('exec-result', '', 101, {
    role: 'tool_result',
    field: 'body',
    tool: {
      toolUseId: 'exec-1',
      call: {
        position: execCallPos,
        name: 'exec',
        origin: 'model',
        ancestorToolUseIds: [],
        presentation: null,
      },
      result: { position: row('', '', 101).position, isError: false, image: false },
    },
  });
  put([chunk(child), chunk(execResult)], 101);
  const tail = projectProcessGroups({
    rows: rows.ordered,
    toolActivity: [],
    activeTurnId: 'run',
    previous: collapsed.entries,
  });
  assert.equal(tail.entries[0].key, initialKey);
  assert.deepEqual(tail.entries[0].rowIds, [stableRowId(child)]);

  const execCall = row('exec-call', '', 1, {
    role: 'tool_call',
    field: 'body',
    tool: {
      toolUseId: 'exec-1',
      call: {
        position: execCallPos,
        name: 'exec',
        origin: 'model',
        ancestorToolUseIds: [],
        presentation: null,
      },
      result: { position: row('', '', 101).position, isError: false, image: false },
    },
  });
  put([chunk(execCall)], 101, true);
  const head = projectProcessGroups({
    rows: rows.ordered,
    toolActivity: [],
    activeTurnId: 'run',
    previous: tail.entries,
  });
  assert.equal(head.entries[0].key, initialKey);
});

test('groupThought, turnThought, and applyWorkTailThought keep active thoughts current without regressing to expanded steps', () => {
  const workRow = (lastThought, { endPos, endField = 'body', endOffset = 0, last } = {}) =>
    row(undefined, '', 2, {
      role: 'thinking',
      field: 'thinking',
      work: {
        end: { position: endPos ?? row('', '', 7).position, field: endField, offset: endOffset },
        last: last ?? { kind: 'tool', presentation: null },
        lastCall: null,
        lastThought,
        firstToolUseId: null,
        kinds: [{ kind: 'thought' }, { kind: 'tool', presentation: null }],
        thoughts: 1,
        tools: 1,
        messages: 0,
        imageCount: 0,
        images: [],
      },
    });
  const req = row('user', 'Check PR', 1, { role: 'user', field: 'body' });
  const oldLoadedThought = row('t1', 'Old expanded thought', 2, {
    role: 'thinking',
    field: 'thinking',
  });
  const t1Work = workRow(
    { position: oldLoadedThought.position, offset: 7, text: 'Initial' },
    {
      endPos: oldLoadedThought.position,
      endField: 'thinking',
      endOffset: 7,
      last: { kind: 'thought' },
    },
  );
  const work2 = workRow({
    position: row('', '', 6).position,
    offset: 20,
    text: 'Newer folded thought',
  });
  const liveThought = {
    key: 'live/model/step-2/att-1/0',
    messageId: 'live-t2',
    role: 'thinking',
    field: 'thinking',
    text: 'Streaming live thought',
    turnId: 'run',
    startSequence: 10,
    modelPart: { stepId: 'step-2', attemptId: 'att-1', ordinal: 0 },
  };
  const lookup = (items) => {
    const map = new Map(items.map((item) => [stableRowId(item), item]));
    return (id) => map.get(id);
  };

  // Returning to tail at an old fence sends work.end.offset; Host tailThought advances both text and cursor.
  assert.deepEqual(historyFollowPosition(t1Work, []), {
    kind: 'after',
    cursor: { position: oldLoadedThought.position, field: 'thinking', offset: 7 },
  });
  const caughtUp = applyWorkTailThought(t1Work, {
    position: oldLoadedThought.position,
    offset: 19,
    text: 'Initial + continued',
  });
  assert.equal(caughtUp.work.end.offset, 19);
  assert.equal(caughtUp.work.lastThought.offset, 19);
  assert.equal(caughtUp.work.lastThought.text, 'Initial + continued');

  // When a tool occupies work.end, tailThought updates lastThought without disturbing the tool pagination cursor.
  const toolEndPos = row('', '', 8).position;
  const toolTailWork = workRow(
    { position: oldLoadedThought.position, offset: 7, text: 'Initial' },
    { endPos: toolEndPos, endField: 'body', endOffset: 0 },
  );
  const toolTailUpdated = applyWorkTailThought(toolTailWork, {
    position: oldLoadedThought.position,
    offset: 17,
    text: 'Initial plus more',
  });
  assert.deepEqual(toolTailUpdated.work.end, { position: toolEndPos, field: 'body', offset: 0 });
  assert.equal(toolTailUpdated.work.lastThought.offset, 17);
  assert.equal(toolTailUpdated.work.lastThought.text, 'Initial plus more');

  // If an in-flight steps expand at fence 7 lands after both a thought continuation (fence 8) and a
  // tool result (fence 9, bumping metadataThrough), follow prioritizes the lagging thought over window.last
  // so one forward page catches up both the thought suffix and the tool result.
  const toolLastCursor = { position: toolEndPos, field: 'body', offset: 0 };
  const updatedWithToolResult = { ...toolTailUpdated, metadataThrough: 9 };
  const loadedSteps = new Map([
    [
      historyRowKey(oldLoadedThought.position, 'thinking'),
      { fragments: [{ offset: 0, text: 'Initial' }], totalBytes: 7 },
    ],
  ]);
  assert.deepEqual(
    groupStepsFollowCursor(
      updatedWithToolResult,
      { after: null, last: toolLastCursor, through: 7 },
      9,
      (k) => loadedSteps.get(k),
    ),
    { position: oldLoadedThought.position, field: 'thinking', offset: 7 },
  );
  // Once the thought step already covers the confirmed offset, follow advances from window.last for new tool metadata,
  // and stops completely once window.through catches up.
  loadedSteps.set(historyRowKey(oldLoadedThought.position, 'thinking'), {
    fragments: [
      { offset: 0, text: 'Initial' },
      { offset: 7, text: ' plus more' },
    ],
    totalBytes: 17,
  });
  assert.deepEqual(
    groupStepsFollowCursor(
      updatedWithToolResult,
      { after: null, last: toolLastCursor, through: 7 },
      9,
      (k) => loadedSteps.get(k),
    ),
    toolLastCursor,
  );
  assert.equal(
    groupStepsFollowCursor(
      updatedWithToolResult,
      { after: null, last: toolLastCursor, through: 9 },
      9,
      (k) => loadedSteps.get(k),
    ),
    null,
  );

  // Collapsed external executor reads work.lastThought and reports thinking title without expanding.
  const foldedOnly = projectProcessGroups({
    rows: [req, caughtUp],
    toolActivity: [],
    activeTurnId: 'run',
  });
  const foldedGroup = foldedOnly.entries.find((entry) => entry.kind === 'process');
  assert.equal(groupThought(foldedGroup, lookup([req, caughtUp])), 'Initial + continued');
  assert.equal(groupLatestIsThought(foldedGroup, lookup([req, caughtUp])), true);
  assert.equal(turnThought([foldedGroup], lookup([req, caughtUp])), 'Initial + continued');

  // After expanding once (oldLoadedThought in rowIds) and collapsing: newer work.lastThought wins.
  const expandedThenUpdated = projectProcessGroups({
    rows: [req, work2, oldLoadedThought],
    toolActivity: [],
    activeTurnId: 'run',
  });
  const updatedGroup = expandedThenUpdated.entries.find((entry) => entry.kind === 'process');
  assert.equal(
    groupThought(updatedGroup, lookup([req, work2, oldLoadedThought])),
    'Newer folded thought',
  );
  assert.equal(groupLatestIsThought(updatedGroup, lookup([req, work2, oldLoadedThought])), false);

  // While a new native thought streams live, it takes precedence over work.lastThought.
  const withLive = projectProcessGroups({
    rows: [req, work2, oldLoadedThought, liveThought],
    toolActivity: [],
    activeTurnId: 'run',
  });
  const liveGroup = withLive.entries.find((entry) => entry.kind === 'process');
  assert.equal(
    groupThought(liveGroup, lookup([req, work2, oldLoadedThought, liveThought])),
    'Streaming live thought',
  );
  assert.equal(
    groupLatestIsThought(liveGroup, lookup([req, work2, oldLoadedThought, liveThought])),
    true,
  );

  // Conversation view without work summary derives both thought and title from group.rowIds.
  const ungrouped = projectProcessGroups({
    rows: [req, oldLoadedThought],
    toolActivity: [],
    activeTurnId: 'run',
  });
  const ungroupedProc = ungrouped.entries.find((entry) => entry.kind === 'process');
  assert.equal(
    groupThought(ungroupedProc, lookup([req, oldLoadedThought])),
    'Old expanded thought',
  );
  assert.equal(groupLatestIsThought(ungroupedProc, lookup([req, oldLoadedThought])), true);

  // Streaming answer closes groups so folded TurnSummary clears its peek.
  const streamingAnswer = row('ans', 'Here is the review', 20, {
    role: 'assistant',
    field: 'body',
    finalAnswer: true,
  });
  const answering = projectProcessGroups({
    rows: [req, work2, streamingAnswer],
    toolActivity: [],
    activeTurnId: 'run',
    answerTurnId: 'run',
  });
  const closedGroups = answering.entries.filter((entry) => entry.kind === 'process');
  assert.equal(turnThought(closedGroups, lookup([req, work2, streamingAnswer])), null);
});

test('cross-group paired tool results do not spawn duplicate process groups or keys', () => {
  const rows = new HistoryRows();
  const chunk = ({ key, ...rest }) => ({ ...rest, offset: 0, totalBytes: rest.text.length });
  const put = (items, through) =>
    rows.put(mergeHistoryPage(items, (key) => rows.byKey.get(key), false, through));

  const callPos = row('', '', 10).position;
  const group1Work = row(undefined, '', 10, {
    role: 'tool_call',
    field: 'body',
    work: {
      end: { position: callPos, field: 'body', offset: 0 },
      last: { kind: 'tool', presentation: null },
      firstToolUseId: 'clippy-1',
      lastCall: null,
      kinds: [{ kind: 'tool', presentation: null }],
      thoughts: 0,
      tools: 1,
      messages: 0,
      imageCount: 0,
      images: [],
    },
  });
  const commentary = row('msg-1', 'Running cargo clippy now.', 11, {
    role: 'assistant',
    field: 'body',
  });
  const crossGroupResult = row('clippy-res', 'error', 12, {
    role: 'tool_result',
    field: 'body',
    tool: {
      toolUseId: 'clippy-1',
      call: {
        position: callPos,
        name: 'run_command',
        origin: 'executor',
        ancestorToolUseIds: [],
        presentation: null,
      },
      result: { position: row('', '', 12).position, isError: true, image: false },
    },
  });
  const thought = row('t2', 'Compilation succeeds across all crates.', 13, {
    role: 'thinking',
    field: 'thinking',
  });
  const group2Work = row(undefined, '', 13, {
    role: 'thinking',
    field: 'thinking',
    work: {
      end: { position: thought.position, field: 'thinking', offset: 0 },
      last: { kind: 'thought' },
      firstToolUseId: null,
      lastCall: null,
      kinds: [{ kind: 'thought' }],
      thoughts: 1,
      tools: 0,
      messages: 0,
      imageCount: 0,
      images: [],
    },
  });

  put(
    [
      chunk(group1Work),
      chunk(commentary),
      chunk(crossGroupResult),
      chunk(group2Work),
      chunk(thought),
    ],
    13,
  );
  const projected = projectProcessGroups({
    rows: orderProcessRows(rows.ordered),
    toolActivity: [],
    activeTurnId: 'run',
  });
  const groups = projected.entries.filter((entry) => entry.kind === 'process');
  assert.equal(groups.length, 2);
  assert.notEqual(groups[0].key, groups[1].key);
  assert.equal(groups[0].workRowId, stableRowId(group1Work));
  assert.equal(groups[1].workRowId, stableRowId(group2Work));
  assert.deepEqual(groups[1].rowIds, [stableRowId(thought)]);
});

test('expanding an earlier group while its tool settles across a boundary refreshes the card without duplicating it', () => {
  const rows = new HistoryRows();
  const settlements = new PendingToolSettlements();
  const chunk = ({ key, ...rest }) => ({ ...rest, offset: 0, totalBytes: rest.text.length });
  const put = (items, through) =>
    rows.put(mergeHistoryPage(items, (key) => rows.byKey.get(key), false, through));

  const callPos = row('', '', 10).position;
  const g1Work = row(undefined, '', 10, {
    role: 'tool_call',
    field: 'body',
    work: {
      end: { position: callPos, field: 'body', offset: 0 },
      last: { kind: 'tool', presentation: null },
      firstToolUseId: 't1',
      lastCall: null,
      kinds: [{ kind: 'tool', presentation: null }],
      thoughts: 0,
      tools: 1,
      messages: 0,
      imageCount: 0,
      images: [],
    },
  });
  const commentary = row('m1', 'Running probe.', 11, { role: 'assistant', field: 'body' });
  put([chunk(g1Work), chunk(commentary)], 12);

  // User expands Group 1 at fence 12; its steps read is still in flight when T1 settles at 13.
  const inFlight = settlements.beginRead(12);
  settlements.recordSettlement('t1', 13, rows.pendingTools, 12, true);

  // Chat tail follow advances the window to fence 13 (Group 2 has only its own thought, not T1).
  const g2Thought = row('th2', 'Next step.', 14, { role: 'thinking', field: 'thinking' });
  const g2Work = row(undefined, '', 14, {
    role: 'thinking',
    field: 'thinking',
    work: {
      end: { position: g2Thought.position, field: 'thinking', offset: 0 },
      last: { kind: 'thought' },
      firstToolUseId: null,
      lastCall: null,
      kinds: [{ kind: 'thought' }],
      thoughts: 1,
      tools: 0,
      messages: 0,
      imageCount: 0,
      images: [],
    },
  });
  put([chunk(g2Work)], 13);
  settlements.prune(13, true);
  assert.equal(settlements.takeStalePending(rows.pendingTools, 13).length, 0);

  // Now the older steps@12 response lands with T1 still unsettled.
  const staleCall = chunk(
    row('call-10', '', 10, {
      role: 'tool_call',
      field: 'body',
      tool: {
        toolUseId: 't1',
        call: {
          position: callPos,
          name: 'run_command',
          origin: 'executor',
          ancestorToolUseIds: [],
          presentation: null,
        },
        result: null,
      },
    }),
  );
  put([staleCall], 12);
  const needsRefresh = settlements.observeMergedPage([staleCall], 12, rows.pendingTools, 13, true);
  settlements.endRead(inFlight, 13, true);
  assert.equal(needsRefresh, true);
  assert.equal(settlements.recentSize, 0);

  // Follow refreshes only the stale call at fence 13, delivering the error result to Group 1.
  const toRefresh = settlements.takeStalePending(rows.pendingTools, 13);
  assert.equal(toRefresh.length, 1);
  assert.equal(toRefresh[0].tool?.toolUseId, 't1');
  const refreshedCall = {
    ...staleCall,
    tool: {
      ...staleCall.tool,
      result: { position: row('', '', 13).position, isError: true, image: false },
    },
  };
  put([refreshedCall], 13);

  const projected = projectProcessGroups({
    rows: orderProcessRows(rows.ordered),
    toolActivity: [],
    activeTurnId: 'run',
  });
  const groups = projected.entries.filter((entry) => entry.kind === 'process');
  assert.equal(groups.length, 2);
  assert.equal(groups[0].rowIds.length, 1);
  assert.equal(projected.rowsById.get(groups[0].rowIds[0])?.tool?.result?.isError, true);
  assert.deepEqual(groups[1].toolIds, []);
});

test('tail follow that already delivers paired results schedules zero extra per-tool refreshes', () => {
  const rows = new HistoryRows();
  const settlements = new PendingToolSettlements();
  const chunk = ({ key, ...rest }) => ({ ...rest, offset: 0, totalBytes: rest.text.length });
  const put = (items, through) =>
    rows.put(mergeHistoryPage(items, (key) => rows.byKey.get(key), false, through));

  const ids = ['t1', 't2', 't3', 't4'];
  const calls = ids.map((id, i) =>
    chunk(
      row(`call-${i}`, '', 10 + i, {
        role: 'tool_call',
        field: 'body',
        tool: {
          toolUseId: id,
          call: {
            position: row('', '', 10 + i).position,
            name: 'read_file',
            origin: 'executor',
            ancestorToolUseIds: [],
            presentation: null,
          },
          result: null,
        },
      }),
    ),
  );
  put(calls, 14);
  for (let i = 0; i < ids.length; i++) {
    settlements.recordSettlement(ids[i], 20 + i, rows.pendingTools, 14, true);
  }

  // Conversation-view tail follow returns the paired tool_result rows directly.
  const results = ids.map((id, i) =>
    chunk(
      row(`res-${i}`, 'ok', 20 + i, {
        role: 'tool_result',
        field: 'body',
        tool: {
          toolUseId: id,
          call: calls[i].tool.call,
          result: { position: row('', '', 20 + i).position, isError: false, image: false },
        },
      }),
    ),
  );
  put(results, 24);
  settlements.prune(24, true);
  assert.deepEqual(settlements.takeStalePending(rows.pendingTools, 24), []);
  assert.equal(settlements.recentSize, 0);
});

test('older follow fence defers newer settlements, and returning from a non-tail window reconciles pending calls without retaining history-browse settlements', () => {
  const rows = new HistoryRows();
  const settlements = new PendingToolSettlements();
  const chunk = ({ key, ...rest }) => ({ ...rest, offset: 0, totalBytes: rest.text.length });
  const put = (items, through) =>
    rows.put(mergeHistoryPage(items, (key) => rows.byKey.get(key), false, through));

  const callPos = row('', '', 10).position;
  const openCall = chunk(
    row('call-10', '', 10, {
      role: 'tool_call',
      field: 'body',
      tool: {
        toolUseId: 't1',
        call: {
          position: callPos,
          name: 'run_command',
          origin: 'executor',
          ancestorToolUseIds: [],
          presentation: null,
        },
        result: null,
      },
    }),
  );
  put([openCall], 11);

  // While follow@12 is in flight, T1 settles at sequence 13.
  settlements.recordSettlement('t1', 13, rows.pendingTools, 11, true);
  settlements.prune(12, true);
  assert.deepEqual(settlements.takeStalePending(rows.pendingTools, 12), []);

  // Next pass follow@13 consumes it and delivers the refreshed error result.
  settlements.prune(13, true);
  const refreshed = settlements.takeStalePending(rows.pendingTools, 13);
  assert.equal(refreshed.length, 1);
  assert.equal(refreshed[0].tool?.toolUseId, 't1');
  put(
    [
      {
        ...openCall,
        tool: {
          ...openCall.tool,
          result: { position: row('', '', 13).position, isError: true, image: false },
        },
      },
    ],
    13,
  );
  assert.equal(rows.byId.get(stableRowId(openCall))?.tool?.result?.isError, true);

  // Non-tail window at fence 19: settlements during non-tail step reads are never retained.
  // Even when steps@19 lands AFTER extendHistory flips after=null (while follow@20 is still in
  // flight at windowThrough=19), reconciling after chat@20 publishes still catches T2.
  const rows2 = new HistoryRows();
  const settlements2 = new PendingToolSettlements();
  const put2 = (items, through) =>
    rows2.put(mergeHistoryPage(items, (key) => rows2.byKey.get(key), false, through));
  const nonTailRead = settlements2.beginRead(19);
  for (let i = 0; i < 100; i++) {
    settlements2.recordSettlement(`other-${i}`, 20 + i, rows2.pendingTools, 19, false);
  }
  const t2Call = chunk(
    row('call-18', '', 18, {
      role: 'tool_call',
      field: 'body',
      tool: {
        toolUseId: 't2',
        call: {
          position: row('', '', 18).position,
          name: 'run_command',
          origin: 'executor',
          ancestorToolUseIds: [],
          presentation: null,
        },
        result: null,
      },
    }),
  );
  // extendHistory reaches after=null (windowThrough is still 19 while follow@20 is in flight).
  // steps@19 returns in this gap: observeMergedPage sees 19 < 19 === false, and endRead clears recent.
  put2([t2Call], 19);
  assert.equal(settlements2.observeMergedPage([t2Call], 19, rows2.pendingTools, 19, true), false);
  settlements2.endRead(nonTailRead, 19, true);
  assert.equal(settlements2.recentSize, 0);

  // follow@20 publishes chat@20 and then runs the one-shot tail handoff reconcilePending(20).
  settlements2.prune(20, true);
  settlements2.reconcilePending(rows2.pendingTools, 20);
  const handoff = settlements2.takeStalePending(rows2.pendingTools, 20);
  assert.equal(handoff.length, 1);
  assert.equal(handoff[0].tool?.toolUseId, 't2');
  put2(
    [
      {
        ...t2Call,
        tool: {
          ...t2Call.tool,
          result: { position: row('', '', 20).position, isError: true, image: false },
        },
      },
    ],
    20,
  );
  assert.equal(rows2.byId.get(stableRowId(t2Call))?.tool?.result?.isError, true);
});

test('groupLatestToolPresentation resolves the exact latest tool icon from work.lastToolPresentation without jumping on expand', () => {
  const req = row('req', 'Inspect the repo', 1, { role: 'user', field: 'body' });
  const lookup = (list) => {
    const map = new Map(list.map((item) => [stableRowId(item), item]));
    return (id) => map.get(id);
  };
  const workSummary = (id, seq, work) =>
    row(id, '', seq, {
      role: 'assistant',
      field: 'body',
      work: {
        end: row('', '', seq + 5).position,
        lastCall: null,
        lastThought: null,
        thoughts: 1,
        tools: 3,
        messages: 0,
        imageCount: 0,
        images: [],
        ...work,
      },
    });

  // Read file -> Run command -> Read file -> Thought:
  // work.kinds is deduplicated by first appearance ([read_file, run_command, thought]), while
  // work.lastToolPresentation records the actual latest tool (read_file) so expanding never jumps.
  const multiToolFolded = workSummary('w-multi', 2, {
    last: { kind: 'thought' },
    lastToolPresentation: 'read_file',
    kinds: [
      { kind: 'tool', presentation: 'read_file' },
      { kind: 'tool', presentation: 'run_command' },
      { kind: 'thought' },
    ],
  });
  const multiProjected = projectProcessGroups({
    rows: [req, multiToolFolded],
    toolActivity: [],
    activeTurnId: null,
  });
  const multiGroup = multiProjected.entries.find((entry) => entry.kind === 'process');
  assert.equal(
    groupLatestToolPresentation(multiGroup, lookup([req, multiToolFolded])),
    'read_file',
  );

  // Generic latest tool (no presentation key) has tools > 0 and omitted lastToolPresentation -> null.
  const genericToolFolded = workSummary('w-generic', 10, {
    last: { kind: 'thought' },
    tools: 2,
    kinds: [
      { kind: 'tool', presentation: 'read_file' },
      { kind: 'tool', presentation: null },
    ],
  });
  const genericProjected = projectProcessGroups({
    rows: [req, genericToolFolded],
    toolActivity: [],
    activeTurnId: null,
  });
  const genericGroup = genericProjected.entries.find((entry) => entry.kind === 'process');
  assert.equal(groupLatestToolPresentation(genericGroup, lookup([req, genericToolFolded])), null);

  // Thinking-only group (tools: 0) wears no icon -> undefined.
  const thoughtOnly = workSummary('w-thought', 20, {
    last: { kind: 'thought' },
    kinds: [{ kind: 'thought' }],
    tools: 0,
  });
  const thoughtProjected = projectProcessGroups({
    rows: [req, thoughtOnly],
    toolActivity: [],
    activeTurnId: null,
  });
  const thoughtGroup = thoughtProjected.entries.find((entry) => entry.kind === 'process');
  assert.equal(groupLatestToolPresentation(thoughtGroup, lookup([req, thoughtOnly])), undefined);

  // Once step rows are loaded, scanning loaded rowIds resolves the exact same latest tool.
  const loadedTool = row('t-read', '', 4, {
    role: 'assistant',
    field: 'body',
    tool: {
      toolUseId: 'tu-read',
      call: {
        position: row('', '', 4).position,
        name: 'read_file',
        origin: 'executor',
        ancestorToolUseIds: [],
        presentation: 'read_file',
      },
      result: null,
    },
  });
  const expandedProjected = projectProcessGroups({
    rows: [req, multiToolFolded, loadedTool],
    toolActivity: [],
    activeTurnId: null,
  });
  const expandedGroup = expandedProjected.entries.find((entry) => entry.kind === 'process');
  assert.equal(
    groupLatestToolPresentation(expandedGroup, lookup([req, multiToolFolded, loadedTool])),
    'read_file',
  );
});
