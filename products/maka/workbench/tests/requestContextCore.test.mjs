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
  buildContextOutline,
  buildRawSections,
  buildToolCallLinkIndex,
  clampDockedWidth,
  clampTextLines,
  collectCalledToolNames,
  computeContextComposition,
  computeInspectorContainerLayout,
  createAutoSidebarController,
  createRequestContextController,
  extractToolSchemaParams,
  foldBase64String,
  formatContextAsJson,
  formatContextAsPlainText,
  formatNonDefaultParameters,
  groupContextTools,
  partitionContextMessages,
} from '../app/trajectory/requestContextCore.ts';

function sampleOverview(overrides = {}) {
  return {
    section: 'overview',
    fidelity: 'exact',
    stepId: 'step-1',
    attemptId: 'att-1',
    purpose: 'main',
    parameters: {
      modelId: 'gpt-5.4',
      providerId: 'openai',
      connectionSlug: 'openai-main',
      thinkingLevel: 'high',
      toolChoice: 'auto',
      maxOutputTokens: 4096,
      protocol: 'maka.native-model-input',
      wireFormat: 'responses',
    },
    breakdown: {
      system: { contentBytes: 9000, estimatedTokens: 3000 },
      user: { contentBytes: 3000, estimatedTokens: 1000 },
      assistant: { contentBytes: 6000, estimatedTokens: 2000 },
      tool: { contentBytes: 3000, estimatedTokens: 1000 },
      toolSchemas: { contentBytes: 6000, estimatedTokens: 2000 },
      counts: { messages: 16, media: 1, toolCalls: 2, toolResults: 2, tools: 4 },
    },
    estimatedInputTokens: 9000,
    contextWindow: 128000,
    inputLimit: 128000,
    declaredWindow: 108800,
    messageCount: 16,
    toolCount: 4,
    systemEstimatedTokens: 3000,
    systemPrompt: {
      rendered: 'Base prompt\n\nDynamic env',
      blocks: [
        {
          kind: 'base_instructions',
          label: 'Base',
          text: 'Base prompt',
          bytes: 11,
          estimatedTokens: 2500,
        },
        {
          kind: 'dynamic_context',
          label: 'Dynamic',
          text: 'Dynamic env',
          bytes: 11,
          estimatedTokens: 500,
        },
      ],
      sources: [],
    },
    usage: {
      input_tokens: 9000,
      cache_read_tokens: 4500,
      output_tokens: 400,
    },
    outcome: 'success',
    ...overrides,
  };
}

test('computeInspectorContainerLayout handles docked, wide drawer, and narrow sheet modes', () => {
  assert.equal(clampDockedWidth(200), 360);
  assert.equal(clampDockedWidth(900), 560);
  assert.equal(clampDockedWidth(440), 440);

  const docked = computeInspectorContainerLayout({
    containerWidth: 1100,
    terminal: false,
    surfaceMode: 'docked',
    dockedWidth: 440,
    activeTab: 'context',
  });
  assert.deepEqual(docked, { kind: 'docked', width: 440 });

  const wide = computeInspectorContainerLayout({
    containerWidth: 1000,
    terminal: false,
    surfaceMode: 'expanded',
    dockedWidth: 440,
    activeTab: 'context',
  });
  assert.deepEqual(wide, { kind: 'expanded', width: 952, peekWidth: 48 });

  const wideCapped = computeInspectorContainerLayout({
    containerWidth: 1600,
    terminal: false,
    surfaceMode: 'expanded',
    dockedWidth: 440,
    activeTab: 'context',
  });
  assert.deepEqual(wideCapped, { kind: 'expanded', width: 1160, peekWidth: 440 });

  const narrowOverview = computeInspectorContainerLayout({
    containerWidth: 700,
    terminal: false,
    surfaceMode: 'docked',
    dockedWidth: 420,
    activeTab: 'overview',
  });
  assert.deepEqual(narrowOverview, { kind: 'sheet', width: '100%', height: '48%' });

  const narrowContext = computeInspectorContainerLayout({
    containerWidth: 700,
    terminal: false,
    surfaceMode: 'docked',
    dockedWidth: 420,
    activeTab: 'context',
  });
  assert.deepEqual(narrowContext, { kind: 'sheet', width: '100%', height: '78%' });
});

test('createAutoSidebarController folds below 560px timeline and restores only auto-folds', () => {
  let expanded = true;
  const ctrl = createAutoSidebarController({
    isExpanded: () => expanded,
    setExpanded: (next) => {
      expanded = next;
    },
  });

  // Enough room (1100 - 420 = 680 >= 560): stays expanded.
  ctrl.sync({ inspectorOpen: true, docked: true, containerWidth: 1100, inspectorWidth: 420 });
  assert.equal(expanded, true);
  assert.equal(ctrl.isAutoCollapsed(), false);

  // Tight room (900 - 420 = 480 < 560): auto-folds sidebar.
  ctrl.sync({ inspectorOpen: true, docked: true, containerWidth: 900, inspectorWidth: 420 });
  assert.equal(expanded, false);
  assert.equal(ctrl.isAutoCollapsed(), true);

  // Closing inspector restores that auto-fold.
  ctrl.restoreIfAutoCollapsed();
  assert.equal(expanded, true);
  assert.equal(ctrl.isAutoCollapsed(), false);

  // If user manually collapsed sidebar before opening, closing MUST NOT reopen it.
  expanded = false;
  ctrl.sync({ inspectorOpen: true, docked: true, containerWidth: 900, inspectorWidth: 420 });
  assert.equal(ctrl.isAutoCollapsed(), false);
  ctrl.restoreIfAutoCollapsed();
  assert.equal(expanded, false);

  // If user manually re-opens sidebar while inspector is open, auto-restore ownership is cleared.
  expanded = true;
  ctrl.sync({ inspectorOpen: true, docked: true, containerWidth: 900, inspectorWidth: 420 });
  assert.equal(expanded, false);
  assert.equal(ctrl.isAutoCollapsed(), true);
  expanded = true; // manual user re-open
  ctrl.sync({ inspectorOpen: true, docked: true, containerWidth: 900, inspectorWidth: 420 });
  assert.equal(ctrl.isAutoCollapsed(), false);
});

test('computeContextComposition builds 4-color segments and cache boundary ratio', () => {
  const ov = sampleOverview();
  const comp = computeContextComposition(ov, 600);
  assert.deepEqual(
    comp.segments.map((s) => [s.key, s.tokens]),
    [
      ['system', 3000],
      ['tools', 2000],
      ['history', 3400],
      ['added', 600],
    ],
  );
  assert.equal(comp.totalTokens, 9000);
  assert.equal(comp.cacheReadRatio, 0.5);
  assert.equal(comp.cacheReadTokens, 4500);
});

test('formatNonDefaultParameters omits default values and preserves non-default settings', () => {
  const chips = formatNonDefaultParameters({
    modelId: 'claude-4',
    connectionSlug: 'anthropic',
    thinkingLevel: 'off',
    toolChoice: 'auto',
    toolMode: 'standard',
    maxOutputTokens: 8192,
    serviceTier: 'default',
    protocol: 'maka.native-model-input',
    wireFormat: 'anthropic_messages',
    requestCompression: 'none',
  });
  assert.deepEqual(chips, ['claude-4', 'max_out:8192', 'anthropic_messages']);

  const nonDefault = formatNonDefaultParameters({
    modelId: 'gpt-5.4',
    connectionSlug: 'openai',
    thinkingLevel: 'xhigh',
    toolChoice: 'required',
    maxOutputTokens: 4096,
    serviceTier: 'priority',
    protocol: 'maka.native-model-input',
    wireFormat: 'responses',
    requestCompression: 'gzip',
  });
  assert.deepEqual(nonDefault, [
    'gpt-5.4',
    'thinking:xhigh',
    'tool_choice:required',
    'max_out:4096',
    'tier:priority',
    'responses',
    'compress:gzip',
  ]);
});

test('groupContextTools strips redundant mcp__server__ prefixes, flags used tools, and parses schema params', () => {
  const tools = [
    {
      name: 'mcp__github__list_issues',
      description: 'List issues in a repo',
      inputSchema: {
        type: 'object',
        required: ['repo'],
        properties: {
          state: { type: 'string', enum: ['open', 'closed'], description: 'Filter state' },
          repo: { type: 'string', description: 'owner/name' },
        },
      },
      estimatedTokens: 120,
    },
    {
      name: 'mcp__github__create_pr',
      description: 'Create pull request',
      inputSchema: { type: 'object', properties: {} },
      estimatedTokens: 90,
    },
    {
      name: 'Read',
      description: 'Read a file',
      inputSchema: {
        type: 'object',
        required: ['path'],
        properties: { path: { type: 'string', description: 'File path' } },
      },
      estimatedTokens: 60,
    },
  ];
  const groups = groupContextTools(tools, new Set(['mcp__github__list_issues']));
  assert.equal(groups.length, 2);
  assert.equal(groups[0].namespace, '');
  assert.equal(groups[0].tools[0].displayName, 'Read');
  assert.equal(groups[0].tools[0].called, false);

  assert.equal(groups[1].namespace, 'github');
  assert.equal(groups[1].isMcp, true);
  assert.equal(groups[1].tools[0].displayName, 'list_issues');
  assert.equal(groups[1].tools[0].called, true);
  assert.equal(groups[1].tools[1].displayName, 'create_pr');
  assert.equal(groups[1].tools[1].called, false);

  const params = extractToolSchemaParams(tools[0].inputSchema);
  assert.deepEqual(
    params.map((p) => [p.name, p.required, p.type]),
    [
      ['repo', true, 'string'],
      ['state', false, 'string'],
    ],
  );
});

test('partitionContextMessages collapses >12 message history prefix and pairs tool_use/tool_result links', () => {
  const messages = [
    { index: 0, role: 'system', parts: [{ kind: 'text', text: 'sys', totalBytes: 3 }] },
  ];
  for (let i = 1; i <= 12; i += 1) {
    messages.push({
      index: i,
      role: i % 2 === 1 ? 'user' : 'assistant',
      parts: [{ kind: 'text', text: 'msg ' + String(i), totalBytes: 8 }],
    });
  }
  messages.push({
    index: 13,
    role: 'assistant',
    parts: [
      {
        kind: 'tool_call',
        toolCallId: 'call_abcdef123456',
        toolName: 'Read',
        input: '{"path":"a.ts"}',
        inputTotalBytes: 15,
      },
    ],
  });
  messages.push({
    index: 14,
    role: 'tool',
    parts: [
      {
        kind: 'tool_result',
        toolCallId: 'call_abcdef123456',
        toolName: 'Read',
        isError: false,
        parts: [{ kind: 'text', text: 'file body', totalBytes: 9 }],
      },
    ],
  });

  const part = partitionContextMessages(messages, messages.length);
  assert.equal(part.shouldCollapsePrefix, true);
  assert.equal(part.prefixCount, 13);
  assert.equal(part.addedStartIndex, 13);

  const links = buildToolCallLinkIndex(messages);
  const link = links.get('call_abcdef123456');
  assert.ok(link);
  assert.equal(link.shortId, '#123456');
  assert.equal(link.callMessageIndex, 13);
  assert.equal(link.resultMessageIndex, 14);

  assert.equal(collectCalledToolNames(messages).has('Read'), true);

  const outlineCollapsed = buildContextOutline(sampleOverview(), messages, part, false);
  assert.equal(
    outlineCollapsed.some((item) => item.kind === 'prefix' && item.count === 13),
    true,
  );
  const outlineExpanded = buildContextOutline(sampleOverview(), messages, part, true);
  assert.equal(
    outlineExpanded.some((item) => item.kind === 'prefix'),
    false,
  );
});

test('clampTextLines, base64 folding, and copy formatters keep large payloads bounded and readable', () => {
  const longText = Array.from({ length: 15 }, (_, i) => 'line-' + String(i + 1)).join('\n');
  const clamped = clampTextLines(longText, 12, 8);
  assert.equal(clamped.isClamped, true);
  assert.equal(clamped.totalLines, 15);
  assert.equal(clamped.preview.split('\n').length, 8);

  const shortClamped = clampTextLines('a\nb\nc', 12, 8);
  assert.equal(shortClamped.isClamped, false);

  const b64 = 'data:image/png;base64,' + 'A'.repeat(4000);
  const folded = foldBase64String(b64);
  assert.match(folded, /^\[base64 image\/png · \d+\.\d+ KB\]$/);

  const ov = sampleOverview();
  const msgs = [
    {
      index: 1,
      role: 'user',
      parts: [{ kind: 'text', text: b64, totalBytes: b64.length }],
    },
  ];
  const raw = buildRawSections(ov, msgs, []);
  const rawJson = formatContextAsJson(ov, msgs, []);
  assert.equal(rawJson.includes('AAAA'.repeat(20)), false);
  assert.equal(rawJson.includes('[base64 image/png'), true);
  assert.ok('system' in raw && 'tools' in raw && 'messages' in raw && 'options' in raw);

  const plain = formatContextAsPlainText(ov, msgs, []);
  assert.match(plain, /# Model Request Context \(gpt-5\.4 · exact\)/);
  assert.match(plain, /## System/);
  assert.match(plain, /\[1\] USER/);
});

test('foldBase64String folds embedded data URLs inside tool_call JSON inputs and plain text', () => {
  const embedded = 'data:image/png;base64,' + 'B'.repeat(400);
  const toolInput = JSON.stringify({
    path: '/tmp/shot.png',
    preview: embedded,
    note: 'see data:text/plain;charset=utf-8;base64,' + 'C'.repeat(120) + ' inline',
  });
  const folded = foldBase64String(toolInput);
  assert.equal(folded.includes('BBBBBBBB'), false);
  assert.equal(folded.includes('CCCCCCCC'), false);
  assert.match(folded, /\[base64 image\/png · 300 B\]/);
  assert.match(folded, /\[base64 text\/plain · 90 B\]/);

  const ov = sampleOverview();
  const rawJson = formatContextAsJson(
    ov,
    [
      {
        index: 1,
        role: 'assistant',
        parts: [
          {
            kind: 'tool_call',
            toolCallId: 'call_embed_1',
            toolName: 'Upload',
            input: toolInput,
            inputTotalBytes: toolInput.length,
          },
        ],
      },
    ],
    [],
  );
  assert.equal(rawJson.includes('BBBBBBBB'), false);
  assert.equal(rawJson.includes('[base64 image/png · 300 B]'), true);
});

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function makeLocator(attemptId, through = 1) {
  return {
    sessionId: 'sess-1',
    through,
    position: { kind: 'live', turnId: 'turn-1', row: 0 },
    attemptId,
  };
}

function makeOverview(attemptId, overrides = {}) {
  return {
    ...sampleOverview(),
    attemptId,
    ...overrides,
  };
}

function makeMessage(index, text) {
  return {
    index,
    role: index % 2 === 1 ? 'user' : 'assistant',
    parts: [{ kind: 'text', text, totalBytes: text.length }],
  };
}

test('requestContextController resets pagination loading on switch, ignores stale errors, and enforces true LRU', async () => {
  const pending = new Map();
  const ctrl = createRequestContextController({
    maxEntries: 2,
    read: (input) => {
      const tag = input.attemptId + ':' + input.section + ':' + String(input.cursor ?? '');
      const d = deferred();
      pending.set(tag, d);
      return d.promise;
    },
  });

  const locA = makeLocator('req-A');
  const locB = makeLocator('req-B');
  const locC = makeLocator('req-C');

  // Load A initial page with nextCursor.
  ctrl.syncTarget(true, locA);
  pending.get('req-A:overview:').resolve(makeOverview('req-A', { messageCount: 2, toolCount: 2 }));
  pending.get('req-A:messages:').resolve({
    section: 'messages',
    fidelity: 'exact',
    totalCount: 2,
    messages: [makeMessage(1, 'A-1')],
    nextCursor: 'a-p2',
  });
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(ctrl.loading(), false);
  assert.equal(ctrl.messages().length, 1);

  // Start A pagination + tools fetch, then switch to B mid-flight.
  const aPage = ctrl.loadMoreMessages();
  const aTools = ctrl.ensureToolsLoaded();
  assert.equal(ctrl.loadingMoreMessages(), true);
  assert.equal(ctrl.loadingTools(), true);

  ctrl.syncTarget(true, locB);
  assert.equal(ctrl.loadingMoreMessages(), false);
  assert.equal(ctrl.loadingTools(), false);
  assert.equal(ctrl.error(), null);

  // Reject stale A requests: B must stay unaffected.
  pending.get('req-A:messages:a-p2').reject(new Error('stale A page fail'));
  pending.get('req-A:tools:').reject(new Error('stale A tools fail'));
  await Promise.all([aPage, aTools]);
  assert.equal(ctrl.error(), null);

  // Resolve B initial and verify B can paginate without being stuck.
  pending.get('req-B:overview:').resolve(makeOverview('req-B', { messageCount: 2, toolCount: 0 }));
  pending.get('req-B:messages:').resolve({
    section: 'messages',
    fidelity: 'exact',
    totalCount: 2,
    messages: [makeMessage(1, 'B-1')],
    nextCursor: 'b-p2',
  });
  await Promise.resolve();
  await Promise.resolve();

  const bPage = ctrl.loadMoreMessages();
  assert.equal(ctrl.loadingMoreMessages(), true);
  pending.get('req-B:messages:b-p2').resolve({
    section: 'messages',
    fidelity: 'exact',
    totalCount: 2,
    messages: [makeMessage(2, 'B-2')],
    nextCursor: null,
  });
  await bPage;
  assert.equal(ctrl.loadingMoreMessages(), false);
  assert.deepEqual(
    ctrl.messages().map((m) => m.parts[0].text),
    ['B-1', 'B-2'],
  );

  // Start a fresh B tools fetch (none needed) — instead start C, fail C after switching back to cached A.
  ctrl.syncTarget(true, locA);
  // Cached hit refreshes A as MRU: order is now [B, A].
  assert.equal(ctrl.overview()?.attemptId, 'req-A');

  // Load C with maxEntries=2: B (LRU) must be evicted, while A and C remain cached.
  ctrl.syncTarget(true, locC);
  pending.get('req-C:overview:').resolve(makeOverview('req-C', { messageCount: 1, toolCount: 0 }));
  pending.get('req-C:messages:').resolve({
    section: 'messages',
    fidelity: 'exact',
    totalCount: 1,
    messages: [makeMessage(1, 'C-1')],
    nextCursor: null,
  });
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(ctrl.cachedOverviewFor(locA)?.attemptId, 'req-A');
  assert.equal(ctrl.cachedOverviewFor(locC)?.attemptId, 'req-C');
  assert.equal(ctrl.cachedOverviewFor(locB), null);

  // Switching to cached A while leaving Context tab resets generation and clears error.
  ctrl.syncTarget(false, locC);
  assert.equal(ctrl.loading(), false);
  assert.equal(ctrl.error(), null);
});

test('requestContextController retry preserves loaded pages and retries only failed pagination', async () => {
  const calls = [];
  let failMessagesPage2 = true;
  let failToolsPage2 = true;
  const ctrl = createRequestContextController({
    read: async (input) => {
      calls.push(input.section + ':' + String(input.cursor ?? ''));
      if (input.section === 'overview') {
        return makeOverview(input.attemptId, { messageCount: 2, toolCount: 2 });
      }
      if (input.section === 'messages') {
        if (!input.cursor) {
          return {
            section: 'messages',
            fidelity: 'exact',
            totalCount: 2,
            messages: [makeMessage(1, 'page-1')],
            nextCursor: 'm2',
          };
        }
        if (failMessagesPage2) {
          failMessagesPage2 = false;
          throw new Error('messages page 2 failed');
        }
        return {
          section: 'messages',
          fidelity: 'exact',
          totalCount: 2,
          messages: [makeMessage(2, 'page-2')],
          nextCursor: null,
        };
      }
      if (!input.cursor) {
        return {
          section: 'tools',
          fidelity: 'exact',
          totalCount: 2,
          toolCatalogDigest: 'd1',
          tools: [{ name: 'Read', description: 'read', inputSchema: {}, estimatedTokens: 10 }],
          nextCursor: 't2',
        };
      }
      if (failToolsPage2) {
        failToolsPage2 = false;
        throw new Error('tools page 2 failed');
      }
      return {
        section: 'tools',
        fidelity: 'exact',
        totalCount: 2,
        toolCatalogDigest: 'd1',
        tools: [{ name: 'Write', description: 'write', inputSchema: {}, estimatedTokens: 10 }],
        nextCursor: null,
      };
    },
  });

  ctrl.syncTarget(true, makeLocator('req-retry'));
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(ctrl.messages().length, 1);

  await ctrl.loadMoreMessages();
  assert.equal(ctrl.error(), 'messages page 2 failed');
  assert.equal(ctrl.messages().length, 1);

  ctrl.retry();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(ctrl.error(), null);
  assert.deepEqual(
    ctrl.messages().map((m) => m.parts[0].text),
    ['page-1', 'page-2'],
  );
  // Overview was NOT refetched during pagination retry.
  assert.equal(calls.filter((c) => c === 'overview:').length, 1);

  await ctrl.ensureToolsLoaded();
  assert.equal(ctrl.tools()?.length, 1);
  await ctrl.loadMoreTools();
  assert.equal(ctrl.error(), 'tools page 2 failed');
  ctrl.retry();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(ctrl.error(), null);
  assert.deepEqual(
    ctrl.tools()?.map((t) => t.name),
    ['Read', 'Write'],
  );
});

test('prepareExportSnapshot fails fast on tools error or stalled cursor and aborts on request switch', async () => {
  // 1. RPC failure must reject immediately without infinite loop.
  let toolCalls = 0;
  const ctrlFail = createRequestContextController({
    read: async (input) => {
      if (input.section === 'overview') return makeOverview(input.attemptId, { toolCount: 2 });
      if (input.section === 'messages') {
        return {
          section: 'messages',
          fidelity: 'exact',
          totalCount: 1,
          messages: [makeMessage(1, 'hello')],
          nextCursor: null,
        };
      }
      toolCalls += 1;
      throw new Error('tools RPC boom');
    },
  });
  ctrlFail.syncTarget(true, makeLocator('req-err'));
  await new Promise((r) => setTimeout(r, 0));
  await assert.rejects(() => ctrlFail.prepareExportSnapshot(), /tools RPC boom/);
  assert.equal(toolCalls, 1);

  // 2. Stalled cursor must abort instead of looping forever.
  let stalledCalls = 0;
  const ctrlStalled = createRequestContextController({
    read: async (input) => {
      if (input.section === 'overview') return makeOverview(input.attemptId, { toolCount: 2 });
      if (input.section === 'messages') {
        return {
          section: 'messages',
          fidelity: 'exact',
          totalCount: 1,
          messages: [makeMessage(1, 'hello')],
          nextCursor: null,
        };
      }
      stalledCalls += 1;
      return {
        section: 'tools',
        fidelity: 'exact',
        totalCount: 2,
        toolCatalogDigest: 'd',
        tools: [{ name: 'Read', description: 'read', inputSchema: {}, estimatedTokens: 10 }],
        nextCursor: 'same-cursor',
      };
    },
  });
  ctrlStalled.syncTarget(true, makeLocator('req-stall'));
  await new Promise((r) => setTimeout(r, 0));
  await assert.rejects(() => ctrlStalled.prepareExportSnapshot(), /did not advance/);
  assert.equal(stalledCalls, 2);

  // 3. Switching requests mid-export returns null so Request A and Request B can never be mixed.
  const pendingTools = deferred();
  const ctrlSwitch = createRequestContextController({
    read: (input) => {
      if (input.section === 'overview') {
        return Promise.resolve(makeOverview(input.attemptId, { toolCount: 1 }));
      }
      if (input.section === 'messages') {
        return Promise.resolve({
          section: 'messages',
          fidelity: 'exact',
          totalCount: 1,
          messages: [makeMessage(1, 'from-' + input.attemptId)],
          nextCursor: null,
        });
      }
      return pendingTools.promise;
    },
  });
  ctrlSwitch.syncTarget(true, makeLocator('req-A'));
  await new Promise((r) => setTimeout(r, 0));
  const exportPromise = ctrlSwitch.prepareExportSnapshot();
  ctrlSwitch.syncTarget(true, makeLocator('req-B'));
  pendingTools.resolve({
    section: 'tools',
    fidelity: 'exact',
    totalCount: 1,
    toolCatalogDigest: 'd',
    tools: [{ name: 'Read', description: 'read', inputSchema: {}, estimatedTokens: 10 }],
    nextCursor: null,
  });
  const snapshot = await exportPromise;
  assert.equal(snapshot, null);
});

test('requestContextController detects cross-GC fidelity degradation and restarts messages from page 1', async () => {
  // Case A: overview=exact, messages page 1=exact, then GC runs before page 2 -> restart from page 1 as reconstructed.
  let gcTriggered = false;
  const pageCalls = [];
  const ctrl = createRequestContextController({
    read: async (input) => {
      if (input.section === 'overview') {
        return makeOverview(input.attemptId, {
          fidelity: gcTriggered ? 'reconstructed' : 'exact',
          messageCount: 2,
          toolCount: 1,
        });
      }
      if (input.section === 'tools') {
        return {
          section: 'tools',
          fidelity: gcTriggered ? 'reconstructed' : 'exact',
          totalCount: 1,
          toolCatalogDigest: 'd',
          tools: [{ name: 'Read', description: 'r', inputSchema: {}, estimatedTokens: 10 }],
          nextCursor: null,
        };
      }
      pageCalls.push(String(input.cursor ?? 'page1') + ':' + (gcTriggered ? 'rec' : 'exact'));
      if (!gcTriggered) {
        return {
          section: 'messages',
          fidelity: 'exact',
          totalCount: 2,
          messages: [makeMessage(1, 'exact-1')],
          nextCursor: 'c2',
        };
      }
      if (!input.cursor) {
        return {
          section: 'messages',
          fidelity: 'reconstructed',
          totalCount: 2,
          messages: [makeMessage(1, 'reconstructed-1')],
          nextCursor: 'rec-c2',
        };
      }
      return {
        section: 'messages',
        fidelity: 'reconstructed',
        totalCount: 2,
        messages: [makeMessage(2, 'reconstructed-2')],
        nextCursor: null,
      };
    },
  });

  ctrl.syncTarget(true, makeLocator('req-gc'));
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(ctrl.overview()?.fidelity, 'exact');
  assert.deepEqual(
    ctrl.messages().map((m) => m.parts[0].text),
    ['exact-1'],
  );

  // GC happens; even if tools load first and flip overview fidelity, messages pagination must STILL restart from page 1.
  gcTriggered = true;
  await ctrl.ensureToolsLoaded();
  assert.equal(ctrl.overview()?.fidelity, 'reconstructed');

  await ctrl.loadMoreMessages();
  assert.equal(ctrl.overview()?.fidelity, 'reconstructed');
  // Exact page 1 was discarded and replaced by reconstructed page 1 — never spliced!
  assert.deepEqual(
    ctrl.messages().map((m) => m.parts[0].text),
    ['reconstructed-1'],
  );
  assert.equal(ctrl.messagesNextCursor(), 'rec-c2');

  await ctrl.loadMoreMessages();
  assert.deepEqual(
    ctrl.messages().map((m) => m.parts[0].text),
    ['reconstructed-1', 'reconstructed-2'],
  );
  assert.deepEqual(pageCalls, ['page1:exact', 'c2:rec', 'page1:rec', 'rec-c2:rec']);

  // Case B: GC lands between parallel overview & messages initial reads (overview=exact, messages=reconstructed).
  const ctrlInitialRace = createRequestContextController({
    read: async (input) => {
      if (input.section === 'overview') {
        return makeOverview(input.attemptId, { fidelity: 'exact', messageCount: 1, toolCount: 0 });
      }
      return {
        section: 'messages',
        fidelity: 'reconstructed',
        totalCount: 1,
        messages: [makeMessage(1, 'rec-only')],
        nextCursor: null,
      };
    },
  });
  ctrlInitialRace.syncTarget(true, makeLocator('req-race'));
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(ctrlInitialRace.overview()?.fidelity, 'reconstructed');
  assert.deepEqual(
    ctrlInitialRace.messages().map((m) => m.parts[0].text),
    ['rec-only'],
  );
});

test('prepareExportSnapshot fetches all remaining message pages and handles mid-export GC degradation', async () => {
  let gcTriggered = false;
  const calls = [];
  const ctrl = createRequestContextController({
    read: async (input) => {
      calls.push(input.section + ':' + String(input.cursor ?? ''));
      if (input.section === 'overview') {
        return makeOverview(input.attemptId, { messageCount: 3, toolCount: 1 });
      }
      if (input.section === 'tools') {
        return {
          section: 'tools',
          fidelity: 'exact',
          totalCount: 1,
          toolCatalogDigest: 'd',
          tools: [{ name: 'Read', description: 'read', inputSchema: {}, estimatedTokens: 10 }],
          nextCursor: null,
        };
      }
      if (!gcTriggered) {
        if (!input.cursor) {
          return {
            section: 'messages',
            fidelity: 'exact',
            totalCount: 3,
            messages: [makeMessage(1, 'exact-1')],
            nextCursor: 'm2',
          };
        }
        // Trigger GC when export reaches page 2 so export must restart from page 1 as reconstructed.
        gcTriggered = true;
        return {
          section: 'messages',
          fidelity: 'reconstructed',
          totalCount: 3,
          messages: [makeMessage(2, 'rec-2-stale')],
          nextCursor: 'r3',
        };
      }
      if (!input.cursor) {
        return {
          section: 'messages',
          fidelity: 'reconstructed',
          totalCount: 3,
          messages: [makeMessage(1, 'rec-1')],
          nextCursor: 'r2',
        };
      }
      if (input.cursor === 'r2') {
        return {
          section: 'messages',
          fidelity: 'reconstructed',
          totalCount: 3,
          messages: [makeMessage(2, 'rec-2')],
          nextCursor: 'r3',
        };
      }
      return {
        section: 'messages',
        fidelity: 'reconstructed',
        totalCount: 3,
        messages: [makeMessage(3, 'rec-3')],
        nextCursor: null,
      };
    },
  });

  ctrl.syncTarget(true, makeLocator('req-export-pages'));
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(ctrl.messages().length, 1);

  const snapshot = await ctrl.prepareExportSnapshot();
  assert.ok(snapshot);
  assert.equal(snapshot.overview.fidelity, 'reconstructed');
  assert.deepEqual(
    snapshot.tools?.map((t) => t.name),
    ['Read'],
  );
  assert.deepEqual(
    snapshot.messages.map((m) => m.parts[0].text),
    ['rec-1', 'rec-2', 'rec-3'],
  );
  assert.deepEqual(calls, [
    'overview:',
    'messages:',
    'tools:',
    'messages:m2',
    'messages:',
    'messages:r2',
    'messages:r3',
  ]);
});

test('ensureToolsLoaded does not auto-retry after initial tools failure until explicit retry', async () => {
  let toolAttempts = 0;
  const ctrl = createRequestContextController({
    read: async (input) => {
      if (input.section === 'overview') {
        return makeOverview(input.attemptId, { messageCount: 1, toolCount: 2 });
      }
      if (input.section === 'messages') {
        return {
          section: 'messages',
          fidelity: 'exact',
          totalCount: 1,
          messages: [makeMessage(1, 'hello')],
          nextCursor: null,
        };
      }
      toolAttempts += 1;
      if (toolAttempts === 1) {
        throw new Error('tools initial fail');
      }
      return {
        section: 'tools',
        fidelity: 'exact',
        totalCount: 2,
        toolCatalogDigest: 'd',
        tools: [{ name: 'Read', description: 'read', inputSchema: {}, estimatedTokens: 10 }],
        nextCursor: null,
      };
    },
  });

  ctrl.syncTarget(true, makeLocator('req-tools-no-loop'));
  await new Promise((r) => setTimeout(r, 0));

  await ctrl.ensureToolsLoaded();
  assert.equal(toolAttempts, 1);
  assert.equal(ctrl.error(), 'tools initial fail');

  // Re-invoking ensureToolsLoaded (e.g. reactive effect re-run) must not auto-retry.
  await ctrl.ensureToolsLoaded();
  assert.equal(toolAttempts, 1);

  // Explicit retry clears the failure and loads tools once.
  ctrl.retry();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(toolAttempts, 2);
  assert.equal(ctrl.error(), null);
  assert.deepEqual(
    ctrl.tools()?.map((t) => t.name),
    ['Read'],
  );
});
