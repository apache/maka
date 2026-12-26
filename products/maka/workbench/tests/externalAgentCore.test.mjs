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
  canUseAcpCandidate,
  connectionTestFromOutcome,
  filterAcpCandidates,
  formatConnectedAcpSummary,
  needsAcpExecutionConsent,
  needsAcpSaveConsent,
  resolveConfiguredAcpCandidateId,
  shouldResetConnectionTest,
} from '../app/externalAgentCore.ts';

test('filterAcpCandidates matches name, executable, and args case-insensitively', () => {
  const candidates = [
    {
      name: 'Gemini CLI',
      executable: '/opt/homebrew/bin/gemini',
      args: ['--acp'],
    },
    {
      name: 'DeepSeek Harness',
      executable: '/usr/local/bin/dsh',
      args: ['--profile', 'acp'],
    },
    {
      name: 'Antigravity',
      executable: '/Users/demo/.local/bin/agy',
      args: ['acp'],
      configuredId: 'antigravity-acp',
    },
  ];
  assert.equal(filterAcpCandidates(candidates, '').length, 3);
  assert.deepEqual(
    filterAcpCandidates(candidates, 'deepseek').map((c) => c.name),
    ['DeepSeek Harness'],
  );
  assert.deepEqual(
    filterAcpCandidates(candidates, '/.local/bin/agy').map((c) => c.name),
    ['Antigravity'],
  );
  assert.deepEqual(
    filterAcpCandidates(candidates, '--profile').map((c) => c.name),
    ['DeepSeek Harness'],
  );
  assert.deepEqual(filterAcpCandidates(candidates, 'nonexistent'), []);
});

test('resolveConfiguredAcpCandidateId and canUseAcpCandidate fall back to Use when configuredId is stale or non-ACP', () => {
  const runtimes = [
    { id: 'codex', kind: 'native' },
    { id: 'opencode', kind: 'acp' },
    { id: 'dsh-custom', kind: 'acp' },
  ];
  assert.equal(resolveConfiguredAcpCandidateId({ configuredId: 'opencode' }, runtimes), 'opencode');
  assert.equal(
    resolveConfiguredAcpCandidateId({ configuredId: 'dsh-custom' }, runtimes),
    'dsh-custom',
  );
  assert.equal(resolveConfiguredAcpCandidateId({ configuredId: 'codex' }, runtimes), null);
  assert.equal(resolveConfiguredAcpCandidateId({ configuredId: 'removed' }, runtimes), null);
  assert.equal(resolveConfiguredAcpCandidateId({ configuredId: null }, runtimes), null);
  assert.equal(resolveConfiguredAcpCandidateId({}, runtimes), null);

  assert.equal(
    canUseAcpCandidate(
      { name: 'OpenCode', executable: '/usr/local/bin/opencode', configuredId: 'opencode' },
      runtimes,
    ),
    false,
  );
  assert.equal(
    canUseAcpCandidate(
      { name: 'Removed', executable: '/usr/local/bin/removed', configuredId: 'removed' },
      runtimes,
    ),
    true,
  );
  assert.equal(
    canUseAcpCandidate(
      { name: 'Codex', executable: '/usr/local/bin/codex', configuredId: 'codex' },
      runtimes,
    ),
    true,
  );
  assert.equal(
    canUseAcpCandidate(
      { name: '   ', executable: '/usr/local/bin/x', configuredId: null },
      runtimes,
    ),
    false,
  );
});

test('consent gates require explicit acknowledgment before executing or enabling unapproved ACP agents', () => {
  assert.equal(needsAcpExecutionConsent({ wasEnabled: false, acknowledged: false }), true);
  assert.equal(needsAcpExecutionConsent({ wasEnabled: false, acknowledged: true }), false);
  assert.equal(needsAcpExecutionConsent({ wasEnabled: true, acknowledged: false }), false);

  assert.equal(
    needsAcpSaveConsent({ enabled: true, wasEnabled: false, acknowledged: false }),
    true,
  );
  assert.equal(
    needsAcpSaveConsent({ enabled: false, wasEnabled: false, acknowledged: false }),
    false,
  );
  assert.equal(
    needsAcpSaveConsent({ enabled: true, wasEnabled: false, acknowledged: true }),
    false,
  );
  assert.equal(
    needsAcpSaveConsent({ enabled: true, wasEnabled: true, acknowledged: false }),
    false,
  );
});

test('connectionTestFromOutcome maps every outcome variant', () => {
  assert.deepEqual(
    connectionTestFromOutcome({
      kind: 'connected',
      protocolVersion: 'ACP v2',
      agent: 'Mock ACP v2 2.1.0',
    }),
    { kind: 'connected', protocolVersion: 'ACP v2', agent: 'Mock ACP v2 2.1.0' },
  );
  assert.deepEqual(connectionTestFromOutcome({ kind: 'connected', protocolVersion: 'ACP v1' }), {
    kind: 'connected',
    protocolVersion: 'ACP v1',
    agent: null,
  });
  assert.deepEqual(
    connectionTestFromOutcome({ kind: 'connected', protocolVersion: 'ACP v2', agent: null }),
    { kind: 'connected', protocolVersion: 'ACP v2', agent: null },
  );
  assert.deepEqual(connectionTestFromOutcome({ kind: 'not_found' }), {
    kind: 'failed',
    reason: 'not_found',
    detail: null,
  });
  assert.deepEqual(connectionTestFromOutcome({ kind: 'unsupported', detail: 'batch shim' }), {
    kind: 'failed',
    reason: 'unsupported',
    detail: 'batch shim',
  });
  assert.deepEqual(connectionTestFromOutcome({ kind: 'failed', detail: 'closed' }), {
    kind: 'failed',
    reason: 'failed',
    detail: 'closed',
  });
});

test('formatConnectedAcpSummary joins agent identity with protocol version', () => {
  assert.equal(
    formatConnectedAcpSummary('ACP v2', 'Mock ACP v2 2.1.0'),
    'Mock ACP v2 2.1.0 (ACP v2)',
  );
  assert.equal(formatConnectedAcpSummary('ACP v1', null), 'ACP v1');
});

test('shouldResetConnectionTest reacts only to command, args, and env edits', () => {
  assert.equal(shouldResetConnectionTest({ executable: 'agent' }), true);
  assert.equal(shouldResetConnectionTest({ argsText: '--acp' }), true);
  assert.equal(shouldResetConnectionTest({ envText: 'KEY=VALUE' }), true);
  assert.equal(shouldResetConnectionTest({}), false);
  assert.equal(shouldResetConnectionTest({ name: 'renamed' }), false);
  assert.equal(shouldResetConnectionTest({ enabled: false }), false);
  assert.equal(shouldResetConnectionTest({ acknowledged: true }), false);
});
