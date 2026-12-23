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
import { contracts } from '../../../../packages/plugin-sdk/src/contracts.ts';
import {
  STAGE_BROWSER_CONTROL_CONTRACT_NAME,
  STAGE_BROWSER_OPEN_PRESENTATION,
  STAGE_BROWSER_OPEN_TOOL_NAME,
  STAGE_BROWSER_TOOL_PROVIDER_CONTRACT,
} from '../contract.ts';
import { activate, close, controlService, deactivate, toolsService } from '../host.ts';

test('STAGE_BROWSER_TOOL_PROVIDER_CONTRACT matches sdk.contracts.toolProvider exactly', () => {
  assert.deepEqual(STAGE_BROWSER_TOOL_PROVIDER_CONTRACT, contracts.toolProvider);
});

test('stage-browser JS host exposes BrowserOpen toolProvider and control bridge', async () => {
  const exports = await activate();
  try {
    assert.equal(exports.tools.contract.name, 'maka.agent.ToolProvider');
    assert.deepEqual(exports.tools.service, ['toolsService']);
    assert.equal(exports.control.contract.name, STAGE_BROWSER_CONTROL_CONTRACT_NAME);
    assert.deepEqual(exports.control.service, ['controlService']);

    const listed = await toolsService.listTools();
    assert.equal(listed.tools.length, 1);
    assert.equal(listed.tools[0].name, STAGE_BROWSER_OPEN_TOOL_NAME);
    assert.equal(listed.tools[0].presentation, STAGE_BROWSER_OPEN_PRESENTATION);

    const unknown = await toolsService.callTool({
      name: 'OtherTool',
      arguments: {},
      sessionId: 'sess-1',
    });
    assert.equal(unknown.isError, true);

    const blocked = await toolsService.callTool({
      name: STAGE_BROWSER_OPEN_TOOL_NAME,
      arguments: { url: 'javascript:alert(1)' },
      sessionId: 'sess-1',
    });
    assert.equal(blocked.isError, true);
    assert.equal(blocked.content.reason, 'unsupported_scheme');

    const blockedFile = await toolsService.callTool({
      name: STAGE_BROWSER_OPEN_TOOL_NAME,
      arguments: { url: 'file:///etc/passwd' },
      sessionId: 'sess-1',
    });
    assert.equal(blockedFile.isError, true);
    assert.equal(blockedFile.content.reason, 'unsupported_scheme');

    const pollPromise = controlService.pollOpenRequests({ afterSeq: 0, timeoutMs: 5000 });
    const opened = await toolsService.callTool({
      name: STAGE_BROWSER_OPEN_TOOL_NAME,
      arguments: {
        url: 'http://localhost:3000/docs',
        title: 'Local Docs',
        newTab: true,
      },
      sessionId: 'sess-42',
    });
    assert.equal(opened.isError, false);
    assert.equal(opened.content.ok, true);
    assert.equal(opened.content.url, 'http://localhost:3000/docs');
    assert.equal(opened.content.openedInStage, true);

    const polled = await pollPromise;
    assert.equal(polled.requests.length, 1);
    assert.equal(polled.requests[0].url, 'http://localhost:3000/docs');
    assert.equal(polled.requests[0].title, 'Local Docs');
    assert.equal(polled.requests[0].newTab, true);
    assert.equal(polled.requests[0].sessionId, 'sess-42');

    const snap = await controlService.snapshot();
    assert.equal(typeof snap.bootId, 'string');
    assert.ok(snap.bootId.length > 0);
    assert.equal(snap.seq, 1);
    assert.equal(snap.requests.length, 0);

    const queuedOnly = await toolsService.callTool({
      name: STAGE_BROWSER_OPEN_TOOL_NAME,
      arguments: { url: 'https://example.com/queued' },
      sessionId: 'sess-42',
    });
    assert.equal(queuedOnly.isError, false);
    assert.equal(queuedOnly.content.ok, true);
    assert.equal(queuedOnly.content.openedInStage, false);
    assert.equal(queuedOnly.content.queued, true);

    const queuedSnap = await controlService.snapshot();
    assert.equal(queuedSnap.seq, 2);
    assert.equal(queuedSnap.requests.length, 1);
    assert.equal(queuedSnap.requests[0].url, 'https://example.com/queued');
  } finally {
    await close();
  }
});

test('stage-browser JS host cleans up waiters on deactivate and resets cleanly on re-activation', async () => {
  await activate();
  try {
    const firstSnap = await controlService.snapshot();
    await toolsService.callTool({
      name: STAGE_BROWSER_OPEN_TOOL_NAME,
      arguments: { url: 'https://example.com/before-deactivate' },
      sessionId: 'sess-1',
    });

    const pendingPoll = controlService.pollOpenRequests({ afterSeq: 1, timeoutMs: 25_000 });
    await deactivate();
    const resolvedPoll = await pendingPoll;
    assert.equal(resolvedPoll.bootId, firstSnap.bootId);
    assert.equal(resolvedPoll.requests.length, 0);

    assert.throws(() => toolsService.listTools(), /stage_browser_not_active/);
    assert.throws(() => controlService.snapshot(), /stage_browser_not_active/);

    await activate();
    const secondSnap = await controlService.snapshot();
    assert.notEqual(secondSnap.bootId, firstSnap.bootId);
    assert.equal(secondSnap.seq, 0);
    assert.deepEqual(secondSnap.requests, []);
  } finally {
    await close();
  }
});
