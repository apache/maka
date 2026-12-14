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
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { isCapsuleApplicable, selectPrunableCapsules, verifyCapsule } from './compat-capsule.mjs';

test('rolling capsule pruning never deletes first-nightly or milestone baselines', () => {
  const assets = [
    { name: 'capsule-first-nightly.tar.gz', created_at: '2026-11-22T00:00:00Z' },
    { name: 'capsule-milestone-0.3.0.tar.gz', created_at: '2026-12-01T00:00:00Z' },
    { name: 'capsule-nightly-0.2.0-nightly.20261122.1.tar.gz', created_at: '2026-11-22T01:00:00Z' },
    { name: 'capsule-nightly-0.2.0-nightly.20261123.1.tar.gz', created_at: '2026-11-23T01:00:00Z' },
    { name: 'capsule-nightly-0.2.0-nightly.20261124.1.tar.gz', created_at: '2026-11-24T01:00:00Z' },
    { name: 'capsule-nightly-0.2.0-nightly.20261125.1.tar.gz', created_at: '2026-11-25T01:00:00Z' },
    { name: 'capsule-nightly-0.2.0-nightly.20261126.1.tar.gz', created_at: '2026-11-26T01:00:00Z' },
  ];
  const pruned = selectPrunableCapsules(assets, 3);
  assert.deepEqual(pruned, [
    'capsule-nightly-0.2.0-nightly.20261123.1.tar.gz',
    'capsule-nightly-0.2.0-nightly.20261122.1.tar.gz',
  ]);
});

test('verifyCapsule rejects non-canonical baseDir without touching the referenced directory', () => {
  const scratch = mkdtempSync(join(tmpdir(), 'maka-capsule-basedir-'));
  const sentinelDir = join(scratch, 'victim');
  const sentinelFile = join(sentinelDir, 'keep.txt');
  const payloadDir = join(scratch, 'payload');
  const tarball = join(scratch, 'malicious.tar.gz');
  try {
    mkdirSync(sentinelDir, { recursive: true });
    writeFileSync(sentinelFile, 'must survive', 'utf8');
    mkdirSync(payloadDir, { recursive: true });
    writeFileSync(
      join(payloadDir, 'capsule-manifest.json'),
      JSON.stringify({ formatVersion: 1, baseDir: sentinelDir }),
      'utf8',
    );
    execFileSync('tar', ['-czf', tarball, '-C', payloadDir, '.']);
    assert.throws(
      () => verifyCapsule({ bin: '/bin/true', capsule: tarball }),
      /does not match canonical mount/,
    );
    assert.equal(existsSync(sentinelFile), true, 'sentinel directory must not be deleted');
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

function makeCapsuleTarball(dir, name, manifest) {
  const payload = join(dir, `payload-${name}`);
  mkdirSync(payload, { recursive: true });
  writeFileSync(join(payload, 'capsule-manifest.json'), JSON.stringify(manifest), 'utf8');
  const tarball = join(dir, `${name}.tar.gz`);
  execFileSync('tar', ['-czf', tarball, '-C', payload, '.']);
  return tarball;
}

test('isCapsuleApplicable skips future and divergent capsules while requiring full history', () => {
  const scratch = mkdtempSync(join(tmpdir(), 'maka-capsule-ancestry-'));
  const repo = join(scratch, 'repo');
  const shallow = join(scratch, 'shallow');
  const gitEnv = {
    ...process.env,
    GIT_AUTHOR_NAME: 'Test',
    GIT_AUTHOR_EMAIL: 'test@example.invalid',
    GIT_COMMITTER_NAME: 'Test',
    GIT_COMMITTER_EMAIL: 'test@example.invalid',
  };
  const git = (cwd, args) =>
    execFileSync('git', ['-c', 'commit.gpgsign=false', ...args], {
      cwd,
      env: gitEnv,
      encoding: 'utf8',
    }).trim();
  try {
    mkdirSync(repo, { recursive: true });
    git(repo, ['init', '-b', 'main']);
    writeFileSync(join(repo, 'f.txt'), 'a\n');
    git(repo, ['add', 'f.txt']);
    git(repo, ['commit', '-m', 'baseline']);
    const shaA = git(repo, ['rev-parse', 'HEAD']);

    writeFileSync(join(repo, 'f.txt'), 'b\n');
    git(repo, ['commit', '-am', 'release-cut']);
    const shaB = git(repo, ['rev-parse', 'HEAD']);

    writeFileSync(join(repo, 'f.txt'), 'c\n');
    git(repo, ['commit', '-am', 'future-nightly']);
    const shaC = git(repo, ['rev-parse', 'HEAD']);

    git(repo, ['checkout', '-b', 'side', shaA]);
    writeFileSync(join(repo, 'side.txt'), 'd\n');
    git(repo, ['add', 'side.txt']);
    git(repo, ['commit', '-m', 'divergent']);
    const shaD = git(repo, ['rev-parse', 'HEAD']);
    git(repo, ['checkout', 'main']);

    const capA = makeCapsuleTarball(scratch, 'baseline', { gitSha: shaA });
    const capB = makeCapsuleTarball(scratch, 'same', { gitSha: shaB });
    const capC = makeCapsuleTarball(scratch, 'future', { gitSha: shaC });
    const capD = makeCapsuleTarball(scratch, 'divergent', { gitSha: shaD });
    const capNoSha = makeCapsuleTarball(scratch, 'nosha', { gitSha: 'local' });
    const capUnknown = makeCapsuleTarball(scratch, 'unknown', {
      gitSha: 'ffffffffffffffffffffffffffffffffffffffff',
    });

    assert.deepEqual(isCapsuleApplicable({ capsulePath: capA, targetCommit: shaB, gitDir: repo }), {
      applicable: true,
      capsuleSha: shaA,
    });
    assert.deepEqual(isCapsuleApplicable({ capsulePath: capB, targetCommit: shaB, gitDir: repo }), {
      applicable: true,
      capsuleSha: shaB,
    });
    assert.deepEqual(isCapsuleApplicable({ capsulePath: capC, targetCommit: shaB, gitDir: repo }), {
      applicable: false,
      capsuleSha: shaC,
      reason: 'not-ancestor',
    });
    assert.deepEqual(isCapsuleApplicable({ capsulePath: capD, targetCommit: shaB, gitDir: repo }), {
      applicable: false,
      capsuleSha: shaD,
      reason: 'not-ancestor',
    });
    assert.deepEqual(
      isCapsuleApplicable({ capsulePath: capNoSha, targetCommit: shaB, gitDir: repo }),
      { applicable: true, capsuleSha: 'local' },
    );
    assert.throws(
      () => isCapsuleApplicable({ capsulePath: capUnknown, targetCommit: shaB, gitDir: repo }),
      /Could not determine git ancestry/,
    );

    execFileSync('git', ['clone', '--depth', '1', `file://${repo}`, shallow], { env: gitEnv });
    assert.throws(
      () => isCapsuleApplicable({ capsulePath: capA, targetCommit: shaC, gitDir: shallow }),
      /shallow git checkout/,
    );
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});
