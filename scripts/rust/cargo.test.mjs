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
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { resolveCargo } from './cargo.mjs';

test('resolveCargo keeps plain Cargo unless MAKA_USE_FORGE is enabled', () => {
  const env = { PATH: '/usr/bin' };
  assert.deepEqual(resolveCargo(env, 'linux'), { command: 'cargo', env });
  assert.throws(
    () => resolveCargo({ MAKA_USE_FORGE: '1', MAKA_FORGE_HOME: '/nonexistent-forge' }, 'linux'),
    /just setup-forge/u,
  );
});

test('resolveCargo selects Forge and pins the toolchain from its manifest', () => {
  const home = mkdtempSync(join(tmpdir(), 'maka-forge-resolve-'));
  try {
    mkdirSync(join(home, 'bin'));
    writeFileSync(join(home, 'bin', 'forge'), '');
    writeFileSync(join(home, 'manifest.json'), JSON.stringify({ rustc_toolchain: '1.101.0' }));
    const resolved = resolveCargo({ MAKA_USE_FORGE: '1', FORGE_HOME: home }, 'linux');
    assert.equal(resolved.command, join(home, 'bin', 'forge'));
    assert.equal(resolved.env.RUSTUP_TOOLCHAIN, '1.101.0');

    const pinned = resolveCargo(
      { MAKA_USE_FORGE: '1', FORGE_HOME: home, RUSTUP_TOOLCHAIN: 'stable' },
      'linux',
    );
    assert.equal(pinned.env.RUSTUP_TOOLCHAIN, 'stable');
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
});
