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
  confirmAfterProjectMcp,
  sendReceiptFailure,
  sendRequiresProjectMcpCheck,
  shouldProbeProjectMcpOnAuthorityWait,
} from '../../../../plugins/agent/conversations/ui/sendReceipt.ts';

test('sendRequiresProjectMcpCheck covers nativeSteer, model, and external host-bridge executors', () => {
  assert.equal(sendRequiresProjectMcpCheck({}), true);
  assert.equal(
    sendRequiresProjectMcpCheck({
      backend: { kind: 'model', connectionId: 'c1', modelId: 'm1' },
    }),
    true,
  );
  assert.equal(
    sendRequiresProjectMcpCheck({
      backend: { kind: 'executor', selection: { executor: 'external', settings: {} } },
    }),
    true,
  );
  assert.equal(
    sendRequiresProjectMcpCheck({
      backend: { kind: 'executor', selection: { executor: 'claude_code', settings: {} } },
    }),
    false,
  );
  assert.equal(sendRequiresProjectMcpCheck({}, { isBaka: true }), false);
  assert.equal(sendRequiresProjectMcpCheck({}, { readOnly: true }), false);
});

test('shouldProbeProjectMcpOnAuthorityWait gates on waiting + authorityUnavailable and excludes read_only / Baka', () => {
  assert.equal(
    shouldProbeProjectMcpOnAuthorityWait({
      state: { kind: 'waiting', authorityUnavailable: true },
      workspaceUnavailable: false,
      isBaka: false,
      access: 'workspace_write',
    }),
    true,
  );
  assert.equal(
    shouldProbeProjectMcpOnAuthorityWait({
      state: { kind: 'waiting', authorityUnavailable: true },
      workspaceUnavailable: false,
      isBaka: false,
      access: 'read_only',
    }),
    false,
  );
  assert.equal(
    shouldProbeProjectMcpOnAuthorityWait({
      state: { kind: 'waiting', authorityUnavailable: true },
      workspaceUnavailable: false,
      isBaka: true,
      access: 'danger_full_access',
    }),
    false,
  );
  assert.equal(
    shouldProbeProjectMcpOnAuthorityWait({
      state: { kind: 'waiting', authorityUnavailable: true },
      workspaceUnavailable: true,
      isBaka: false,
      access: 'workspace_write',
    }),
    false,
  );
  assert.equal(
    shouldProbeProjectMcpOnAuthorityWait({
      state: { kind: 'running' },
      workspaceUnavailable: false,
      isBaka: false,
      access: 'workspace_write',
    }),
    false,
  );
});

test('sendReceiptFailure maps mcp_trust_required to retryable user copy and hides raw error code', () => {
  const rejectedReceipt = {
    kind: 'recorded',
    outcome: {
      kind: 'returned',
      result: {
        kind: 'success',
        value: { kind: 'rejected', reason: 'mcp_trust_required' },
      },
    },
  };
  const rejected = sendReceiptFailure(rejectedReceipt);
  assert.equal(rejected?.retryable, true);
  assert.equal(rejected?.detail.key, 'Approve workspace connections, then retry this message.');

  const legacyFailureReceipt = {
    kind: 'recorded',
    outcome: {
      kind: 'returned',
      result: {
        kind: 'failure',
        diagnostic: 'agent_mcp_trust_required',
      },
    },
  };
  const legacy = sendReceiptFailure(legacyFailureReceipt);
  assert.equal(legacy?.retryable, false);
  assert.equal(legacy?.detail.key, 'Approve workspace connections, then retry this message.');
});

test('confirmAfterProjectMcp abandons undispatched reservation when approval is required', async () => {
  let abandoned = 0;
  let confirmed = 0;
  const blocked = await confirmAfterProjectMcp(
    async () => false,
    async () => {
      abandoned += 1;
    },
    async () => {
      confirmed += 1;
      return 'sent';
    },
  );
  assert.deepEqual(blocked, { kind: 'approval_required' });
  assert.equal(abandoned, 1);
  assert.equal(confirmed, 0);

  const ok = await confirmAfterProjectMcp(
    async () => true,
    async () => {
      abandoned += 1;
    },
    async () => {
      confirmed += 1;
      return 'sent';
    },
  );
  assert.deepEqual(ok, { kind: 'confirmed', value: 'sent' });
  assert.equal(abandoned, 1);
  assert.equal(confirmed, 1);
});
