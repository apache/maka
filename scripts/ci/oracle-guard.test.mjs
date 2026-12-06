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
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import {
  checkOracles,
  evaluateOracleDiff,
  matchesProtectedPath,
  verifyOracleManifest,
} from './oracle-guard.mjs';

test('verifyOracleManifest validates every protected path in the repository', () => {
  const result = verifyOracleManifest();
  assert.equal(result.ok, true, JSON.stringify(result));
  assert.ok(result.manifest.protectedPaths.includes('oracles/manifest.json'));
  assert.ok(result.manifest.protectedPaths.includes('scripts/ci/oracle-guard.mjs'));
  assert.ok(result.manifest.protectedPaths.includes('.github/workflows/pr.yml'));
});

test('matchesProtectedPath handles exact files and protected directories', () => {
  assert.equal(matchesProtectedPath('oracles/manifest.json', 'oracles/manifest.json'), true);
  assert.equal(matchesProtectedPath('oracles/sub/file.rs', 'oracles'), true);
  assert.equal(matchesProtectedPath('oracles-extra/file.rs', 'oracles'), false);
});

test('evaluateOracleDiff blocks unauthorized oracle edits and allows label or env override', () => {
  const manifest = {
    schemaVersion: 1,
    overrideEnv: 'MAKA_ALLOW_ORACLE_CHANGE',
    overrideLabel: 'oracle-change',
    protectedPaths: ['tools/mock-ai/src/watchdog.rs', 'oracles/manifest.json'],
  };

  const clean = evaluateOracleDiff({
    manifest,
    changedFiles: ['plugins/agent/native/src/owner/driver.rs'],
    env: {},
    prLabels: [],
  });
  assert.equal(clean.ok, true);
  assert.deepEqual(clean.touched, []);

  const blocked = evaluateOracleDiff({
    manifest,
    changedFiles: ['tools/mock-ai/src/watchdog.rs'],
    env: {},
    prLabels: ['bug'],
  });
  assert.equal(blocked.ok, false);
  assert.equal(blocked.touched.length, 1);

  const byLabel = evaluateOracleDiff({
    manifest,
    changedFiles: ['tools/mock-ai/src/watchdog.rs'],
    env: {},
    prLabels: ['oracle-change'],
  });
  assert.equal(byLabel.ok, true);

  const byEnv = evaluateOracleDiff({
    manifest,
    changedFiles: ['tools/mock-ai/src/watchdog.rs'],
    env: { MAKA_ALLOW_ORACLE_CHANGE: '1' },
    prLabels: [],
  });
  assert.equal(byEnv.ok, true);
});

test('evaluateOracleDiff prevents self-disabling bypass via base manifest union', () => {
  const baseManifest = {
    schemaVersion: 1,
    overrideEnv: 'MAKA_ALLOW_ORACLE_CHANGE',
    overrideLabel: 'oracle-change',
    protectedPaths: ['oracles/manifest.json', 'tools/mock-ai/src/watchdog.rs'],
  };
  // Malicious PR removes watchdog.rs from HEAD manifest and changes overrideLabel to "bug".
  const weakenedHeadManifest = {
    schemaVersion: 1,
    overrideEnv: 'MAKA_ALLOW_ORACLE_CHANGE',
    overrideLabel: 'bug',
    protectedPaths: ['README.md'],
  };

  const result = evaluateOracleDiff({
    manifest: weakenedHeadManifest,
    baseManifest,
    changedFiles: ['oracles/manifest.json', 'tools/mock-ai/src/watchdog.rs'],
    env: {},
    prLabels: ['bug'],
  });
  assert.equal(result.ok, false);
  assert.equal(result.touched.length, 2);
  assert.equal(result.effectiveManifest.overrideLabel, 'oracle-change');
});

test('checkOracles fails closed when an explicit or PR diff base cannot be resolved', () => {
  assert.throws(
    () => checkOracles({ baseRef: 'nonexistent-commit-sha-000000000000' }),
    /could not resolve git diff base/i,
  );

  // Use an isolated single-commit repo (non-merge HEAD) so the test does not depend on
  // whether the outer CI checkout is a GitHub PR merge commit with HEAD^2 present.
  const dir = mkdtempSync(join(tmpdir(), 'maka-oracle-guard-test-'));
  try {
    mkdirSync(join(dir, 'oracles'), { recursive: true });
    writeFileSync(
      join(dir, 'oracles/manifest.json'),
      JSON.stringify({ schemaVersion: 1, protectedPaths: ['oracles/manifest.json'] }),
    );
    execFileSync('git', ['init', '-q'], { cwd: dir });
    execFileSync('git', ['config', 'user.email', 'test@maka.local'], { cwd: dir });
    execFileSync('git', ['config', 'user.name', 'Test'], { cwd: dir });
    execFileSync('git', ['add', '-A'], { cwd: dir });
    execFileSync('git', ['commit', '-q', '-m', 'init'], { cwd: dir });

    assert.throws(
      () =>
        checkOracles({
          root: dir,
          env: { GITHUB_EVENT_NAME: 'pull_request', GITHUB_EVENT_PATH: '/nonexistent/event.json' },
        }),
      /requires a resolvable base commit/i,
    );
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
