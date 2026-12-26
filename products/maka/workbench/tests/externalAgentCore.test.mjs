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
  filterAcpCandidates,
  resolveConfiguredAcpCandidateId,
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
