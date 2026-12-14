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
import { test } from 'node:test';
import {
  buildOracleTriageRecord,
  classifyViolation,
  extractDiagnosticBundles,
  redactCassetteNdjson,
} from './trace-to-oracle.mjs';

test('trace-to-oracle extracts DiagnosticBundle lines, redacts secrets and Windows paths, and routes by prefix & scenario', () => {
  const rawLog = [
    'some noisy host stderr line',
    'MAKA_DIAGNOSTIC_BUNDLE=' +
      JSON.stringify({
        schemaVersion: 1,
        scenario: 'micro_chaos_mixed_protocol',
        seed: 1337,
        violationKind: 'watchdog::DuplicateToolResult',
        summary:
          'failed for Bearer secretToken123456 in /Users/alice/work and C:\\Users\\maka_e2e\\root with sk-abcdefghijklmnop',
        shrunkEventSequence: [
          {
            category: 'protocol',
            code: 'watchdog::DuplicateToolResult',
            detail: 'dup tool result',
          },
        ],
        auditor: {
          headers: {
            'anthropic-api-key': 'sk-ant-secret',
            'x-goog-api-key': 'AIzaSecret',
            access_token: 'oauth-token-123',
          },
        },
      }),
  ].join('\n');

  const bundles = extractDiagnosticBundles(rawLog);
  assert.equal(bundles.length, 1);

  const triage = buildOracleTriageRecord(bundles[0]);
  assert.equal(triage.seed, '1337');

  // Verify 64-bit u64::MAX seed is preserved losslessly (no IEEE-754 rounding to ...52000).
  const maxU64Raw =
    '{"schemaVersion":1,"scenario":"micro_chaos_sigkill_reopen","seed":18446744073709551615,"violationKind":"storage::invalid_sqlite_header","summary":"u64 max seed"}';
  const [maxU64Bundle] = extractDiagnosticBundles(maxU64Raw);
  const maxU64Triage = buildOracleTriageRecord(maxU64Bundle);
  assert.equal(maxU64Triage.seed, '18446744073709551615');
  assert.match(maxU64Triage.reproCommand, /MAKA_CHAOS_SEED=18446744073709551615 /);
  assert.equal(triage.targetLayer, 'layer2-protocol-watchdog');
  assert.match(triage.reproCommand, /MAKA_CHAOS_SEED=1337/);
  assert.match(triage.reproCommand, /mainline_reopen::micro_chaos/);
  assert.doesNotMatch(triage.summary, /secretToken123456/);
  assert.doesNotMatch(triage.summary, /alice/);
  assert.doesNotMatch(triage.summary, /maka_e2e/);
  assert.doesNotMatch(triage.summary, /sk-abcdefghijklmnop/);
  assert.match(triage.summary, /Bearer \[REDACTED\]/);
  assert.match(triage.summary, /\/Users\/\[REDACTED\]/);
  assert.match(triage.summary, /C:\\Users\\\[REDACTED\]/);

  const contractTriage = buildOracleTriageRecord({
    schemaVersion: 1,
    scenario: 'contract_workspace_permissions',
    seed: null,
    violationKind: 'invariant::read_only_write_denied',
    summary: 'contract failed',
  });
  assert.equal(contractTriage.targetLayer, 'layer2-contract-invariant');
  assert.match(contractTriage.reproCommand, /mainline_reopen::contracts/);

  const soakTriage = buildOracleTriageRecord({
    schemaVersion: 1,
    scenario: 'codemode_sigkill_soak',
    seed: 99,
    violationKind: 'processes::orphan_child',
    summary: 'orphan pid remained',
  });
  assert.equal(soakTriage.targetLayer, 'layer2-runtime-lifecycle');
  assert.match(soakTriage.reproCommand, /MAKA_CHAOS_SEED=99/);
  assert.match(soakTriage.reproCommand, /mainline_reopen::chaos_soak -- --ignored/);

  assert.equal(classifyViolation('sse_decode_mismatch').targetLayer, 'layer1-invariant');
  assert.equal(
    classifyViolation('storage::uncheckpointed_sidecar').targetLayer,
    'layer2-storage-audit',
  );
  assert.equal(classifyViolation('resources::fd_leak').targetLayer, 'layer2-runtime-lifecycle');
  assert.equal(classifyViolation('upgrade_migration_drift').targetLayer, 'layer3-time-capsule');
  assert.equal(classifyViolation('cognitive_tool_loop').targetLayer, 'layer4-cognitive-eval');
});

test('redactCassetteNdjson strips Authorization, provider API keys, and OAuth tokens while keeping NDJSON valid', () => {
  const line = JSON.stringify({
    path: '/v1/messages',
    requestHeaders: {
      Authorization: 'Bearer live-secret-token',
      'x-api-key': 'sk-1234567890abcdef',
      'anthropic-api-key': 'sk-ant-9876543210',
      'x-goog-api-key': 'goog-key-12345',
      access_token: 'tok-abc',
      'content-type': 'application/json',
    },
    requestBody: { text: 'token gh' + 'p_1234567890abcdef1234 at C:/Users/dev/project' },
  });
  const redacted = redactCassetteNdjson(line);
  const parsed = JSON.parse(redacted.trim());
  assert.equal(parsed.requestHeaders.Authorization, '[REDACTED]');
  assert.equal(parsed.requestHeaders['x-api-key'], '[REDACTED]');
  assert.equal(parsed.requestHeaders['anthropic-api-key'], '[REDACTED]');
  assert.equal(parsed.requestHeaders['x-goog-api-key'], '[REDACTED]');
  assert.equal(parsed.requestHeaders.access_token, '[REDACTED]');
  assert.equal(parsed.requestHeaders['content-type'], 'application/json');
  assert.doesNotMatch(parsed.requestBody.text, /1234567890abcdef/);
  assert.doesNotMatch(parsed.requestBody.text, /Users\/dev/);
});
