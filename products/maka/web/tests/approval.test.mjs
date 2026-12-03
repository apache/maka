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
import { describeApproval, describePermissions } from '../src/lib/approval.ts';

const tr = (key, params) => {
  if (!params) return key;
  return key.replace(/\{(\w+)\}/g, (_, k) => String(params[k] ?? `{${k}}`));
};

test('describePermissions formats filesystem and network rules and rejects unknown shapes', () => {
  const lines = describePermissions(
    {
      filesystem: [{ path: '/tmp/work', scope: 'subtree', access: 'write' }],
      network: { restricted: { destinations: [{ host: 'api.example.test', port: 443 }] } },
    },
    tr,
  );
  assert.deepEqual(lines, [
    'Read/write · path and descendants: /tmp/work',
    'Network: api.example.test:443',
  ]);

  assert.equal(
    describePermissions({ filesystem: [], network: 'allowed', extraField: true }, tr),
    null,
  );
});

test('describeApproval omits scope=once when toolUseId is null and keeps service_approval deny-only', () => {
  const perms = { filesystem: [], network: 'denied' };

  const executorReq = describeApproval(
    {
      kind: 'permissions',
      toolUseId: null,
      request: {
        reason: 'Needs shell',
        command: { command: 'rm -rf /tmp/x', cwd: '/tmp' },
        permissions: perms,
      },
    },
    tr,
  );
  assert.equal(executorReq.command, 'rm -rf /tmp/x');
  assert.equal(executorReq.cwd, '/tmp');
  assert.equal(executorReq.primaryAllow?.answer.decision.scope, 'session');
  assert.equal(executorReq.secondaryAllow, undefined);
  assert.equal(executorReq.deny?.answer.decision.decision, 'deny');

  const toolReq = describeApproval(
    {
      kind: 'permissions',
      toolUseId: 'tu-1',
      request: { reason: 'Read file', permissions: perms },
    },
    tr,
  );
  assert.equal(toolReq.primaryAllow?.answer.decision.scope, 'once');
  assert.equal(toolReq.secondaryAllow?.answer.decision.scope, 'session');

  const serviceReq = describeApproval(
    {
      kind: 'service_approval',
      service: 'github',
      method: 'deleteRepo',
      binding: 'default',
    },
    tr,
  );
  assert.equal(serviceReq.primaryAllow, undefined);
  assert.equal(serviceReq.desktopOnly, true);
  assert.equal(serviceReq.deny?.answer.decision, 'deny');

  const delegatedReq = describeApproval(
    {
      kind: 'session_approval',
      sessionId: 'child-sess',
      requestId: 'child-req',
      answer: { kind: 'client_capability', decision: 'allow' },
    },
    tr,
  );
  assert.equal(delegatedReq.primaryAllow, undefined);
  assert.equal(delegatedReq.secondaryAllow, undefined);
  assert.equal(delegatedReq.desktopOnly, true);
  assert.equal(delegatedReq.deny?.answer.decision, 'deny');
});
