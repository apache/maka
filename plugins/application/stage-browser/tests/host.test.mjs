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
import { MAX_OPEN_QUEUE_SIZE } from '../openQueue.ts';

function createSubscriptionContext(options = {}) {
  const emitted = [];
  let cancelResolve = null;
  let cancelled = false;
  let emitCount = 0;
  let releaseBlockedEmit = null;
  const cancelPromise = new Promise((resolve) => {
    cancelResolve = resolve;
  });
  return {
    emitted,
    cancel() {
      if (cancelled) return;
      cancelled = true;
      cancelResolve?.(null);
      releaseBlockedEmit?.();
    },
    releaseEmit() {
      const release = releaseBlockedEmit;
      releaseBlockedEmit = null;
      release?.();
    },
    context: {
      async invoke(req) {
        if (req.operation === 'emit') {
          emitCount += 1;
          if (options.failOnEmit === emitCount) {
            throw new Error('simulated emit failure');
          }
          if (options.blockOnEmit === emitCount) {
            await new Promise((resolve) => {
              releaseBlockedEmit = resolve;
            });
          }
          if (cancelled) throw new Error('Host subscription is closed');
          emitted.push(req.value);
          return null;
        }
        if (req.operation === 'waitCancelled') {
          return cancelPromise;
        }
        throw new Error(`unexpected op: ${req.operation}`);
      },
    },
  };
}

test('STAGE_BROWSER_TOOL_PROVIDER_CONTRACT matches sdk.contracts.toolProvider exactly', () => {
  assert.deepEqual(STAGE_BROWSER_TOOL_PROVIDER_CONTRACT, contracts.toolProvider);
});

test('stage-browser JS host exposes BrowserOpen toolProvider and native control subscription', async () => {
  const exports = await activate();
  try {
    assert.equal(exports.tools.contract.name, 'maka.agent.ToolProvider');
    assert.deepEqual(exports.tools.service, ['toolsService']);
    assert.equal(exports.control.contract.name, STAGE_BROWSER_CONTROL_CONTRACT_NAME);
    assert.deepEqual(exports.control.service, ['controlService']);
    assert.equal(exports.control.contract.interface.methods.watchOpenRequests.mode, 'subscription');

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

    // Without an active desktop UI subscriber, BrowserOpen queues the request and reports ok: false
    const queuedBeforeUi = await toolsService.callTool({
      name: STAGE_BROWSER_OPEN_TOOL_NAME,
      arguments: { url: 'https://example.com/pre-ui' },
      sessionId: 'sess-42',
    });
    assert.equal(queuedBeforeUi.isError, false);
    assert.equal(queuedBeforeUi.content.ok, false);
    assert.equal(queuedBeforeUi.content.openedInStage, false);
    assert.equal(queuedBeforeUi.content.queued, true);
    assert.equal(queuedBeforeUi.content.reason, 'no_active_stage_ui');
    assert.match(queuedBeforeUi.content.message, /No active desktop Stage Browser/);

    // Connecting a subscription delivers pre-queued items and drains only after emit succeeds
    const subCtx = createSubscriptionContext();
    const watchPromise = controlService.watchOpenRequests(
      { afterSeq: 0 },
      undefined,
      subCtx.context,
    );
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(subCtx.emitted.length, 1);
    assert.equal(subCtx.emitted[0].requests.length, 1);
    assert.equal(subCtx.emitted[0].requests[0].url, 'https://example.com/pre-ui');
    assert.deepEqual((await controlService.snapshot()).requests, []);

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
    assert.equal(opened.content.queued, undefined);
    assert.equal(opened.content.reason, undefined);

    await Promise.resolve();
    await Promise.resolve();
    assert.equal(subCtx.emitted.length, 2);
    assert.equal(subCtx.emitted[1].requests[0].url, 'http://localhost:3000/docs');
    assert.equal(subCtx.emitted[1].requests[0].title, 'Local Docs');
    assert.equal(subCtx.emitted[1].requests[0].newTab, true);
    assert.equal(subCtx.emitted[1].requests[0].sessionId, 'sess-42');
    assert.deepEqual((await controlService.snapshot()).requests, []);

    // Cancelling the subscription immediately deregisters the active UI subscriber
    subCtx.cancel();
    assert.equal(await watchPromise, null);

    const queuedAfterDisconnect = await toolsService.callTool({
      name: STAGE_BROWSER_OPEN_TOOL_NAME,
      arguments: { url: 'https://example.com/after-disconnect' },
      sessionId: 'sess-42',
    });
    assert.equal(queuedAfterDisconnect.isError, false);
    assert.equal(queuedAfterDisconnect.content.ok, false);
    assert.equal(queuedAfterDisconnect.content.openedInStage, false);
    assert.equal(queuedAfterDisconnect.content.queued, true);
    assert.equal(queuedAfterDisconnect.content.reason, 'no_active_stage_ui');

    const queuedSnap = await controlService.snapshot();
    assert.equal(queuedSnap.seq, 3);
    assert.equal(queuedSnap.requests.length, 1);
    assert.equal(queuedSnap.requests[0].url, 'https://example.com/after-disconnect');
  } finally {
    await close();
  }
});

test('stage-browser retains undelivered requests on emit failure and bounds queue under slow consumer backpressure', async () => {
  await activate();
  try {
    await toolsService.callTool({
      name: STAGE_BROWSER_OPEN_TOOL_NAME,
      arguments: { url: 'https://example.com/must-not-drop' },
      sessionId: 'sess-recover',
    });

    // Initial emit fails: request must remain in queue for the next subscriber
    const failedInitial = createSubscriptionContext({ failOnEmit: 1 });
    assert.equal(
      await controlService.watchOpenRequests({ afterSeq: 0 }, undefined, failedInitial.context),
      null,
    );
    assert.equal((await controlService.snapshot()).requests.length, 1);

    // Reconnecting subscriber receives it and blocks on the 2nd emit (simulating slow consumer backpressure)
    const slowSub = createSubscriptionContext({ blockOnEmit: 2 });
    const slowWatch = controlService.watchOpenRequests({ afterSeq: 0 }, undefined, slowSub.context);
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(slowSub.emitted.length, 1);
    assert.equal(slowSub.emitted[0].requests[0].url, 'https://example.com/must-not-drop');
    assert.deepEqual((await controlService.snapshot()).requests, []);

    // Flood while emit #2 is blocked: queue stays bounded at MAX_OPEN_QUEUE_SIZE
    for (let i = 0; i < MAX_OPEN_QUEUE_SIZE + 8; i += 1) {
      await toolsService.callTool({
        name: STAGE_BROWSER_OPEN_TOOL_NAME,
        arguments: { url: `https://example.com/burst-${i}` },
        sessionId: 'sess-recover',
      });
    }
    const backpressureSnap = await controlService.snapshot();
    assert.equal(backpressureSnap.requests.length, MAX_OPEN_QUEUE_SIZE);

    // Slow consumer disconnects mid-backpressure: undelivered bounded tail remains queued
    slowSub.cancel();
    assert.equal(await slowWatch, null);
    assert.equal((await controlService.snapshot()).requests.length, MAX_OPEN_QUEUE_SIZE);

    // Fresh reconnect from last acknowledged seq (1) receives the bounded tail seamlessly
    const recovered = createSubscriptionContext();
    const recoveredWatch = controlService.watchOpenRequests(
      { afterSeq: 1 },
      undefined,
      recovered.context,
    );
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(recovered.emitted.length, 1);
    assert.equal(recovered.emitted[0].requests.length, MAX_OPEN_QUEUE_SIZE);
    assert.equal(recovered.emitted[0].requests[0].url, 'https://example.com/burst-8');
    assert.equal(
      recovered.emitted[0].requests[MAX_OPEN_QUEUE_SIZE - 1].url,
      `https://example.com/burst-${MAX_OPEN_QUEUE_SIZE + 7}`,
    );
    assert.deepEqual((await controlService.snapshot()).requests, []);

    recovered.cancel();
    assert.equal(await recoveredWatch, null);
  } finally {
    await close();
  }
});

test('stage-browser JS host closes active subscriptions immediately on deactivate and resets cleanly', async () => {
  await activate();
  try {
    const firstSnap = await controlService.snapshot();
    const subCtx = createSubscriptionContext();
    const watchPromise = controlService.watchOpenRequests(
      { afterSeq: 0 },
      undefined,
      subCtx.context,
    );
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(subCtx.emitted.length, 1);
    assert.equal(subCtx.emitted[0].bootId, firstSnap.bootId);

    await deactivate();
    assert.equal(await watchPromise, null);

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
