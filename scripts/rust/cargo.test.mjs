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
import { join, resolve } from 'node:path';
import { resolveCargo, resolveForgeHome } from './cargo.mjs';

test('resolveForgeHome prefers platform home variables and normalizes configured paths', () => {
  assert.equal(
    resolveForgeHome({ HOME: '/home/user' }, 'linux', '/fallback'),
    join('/home/user', '.forge'),
  );
  assert.equal(
    resolveForgeHome({ HOME: '/home/user', USERPROFILE: '/profile/user' }, 'win32', '/fallback'),
    join('/profile/user', '.forge'),
  );
  assert.equal(
    resolveForgeHome({ MAKA_FORGE_HOME: '/custom/forge' }, 'linux', '/fallback'),
    resolve('/custom/forge'),
  );
  assert.equal(
    resolveForgeHome({ FORGE_HOME: '/env/forge' }, 'linux', '/fallback'),
    resolve('/env/forge'),
  );
  assert.equal(resolveForgeHome({}, 'linux', '/fallback'), join('/fallback', '.forge'));
});

test('resolveCargo keeps plain Cargo unless MAKA_USE_FORGE is enabled', () => {
  const env = { PATH: '/usr/bin' };
  assert.deepEqual(resolveCargo(env, 'linux'), { command: 'cargo', env });
  assert.throws(
    () => resolveCargo({ MAKA_USE_FORGE: '1', MAKA_FORGE_HOME: '/nonexistent-forge' }, 'linux'),
    /just setup-forge/u,
  );
});

test('resolveCargo selects Forge and sets local runtime environment', () => {
  const home = mkdtempSync(join(tmpdir(), 'maka-forge-resolve-'));
  try {
    mkdirSync(join(home, 'bin'));
    writeFileSync(join(home, 'bin', 'forge'), '');
    writeFileSync(join(home, 'bin', 'forge.exe'), '');
    writeFileSync(
      join(home, 'manifest.json'),
      JSON.stringify({ version: 'v0.42.0', rustc_toolchain: '1.101.0' }),
    );
    const resolved = resolveCargo({ MAKA_USE_FORGE: '1', FORGE_HOME: home }, 'linux');
    assert.equal(resolved.command, join(home, 'bin', 'forge'));
    assert.equal(resolved.env.FORGE_HOME, resolve(home));
    assert.equal(resolved.env.FORGE_THREADS, '1');
    assert.equal(resolved.env.FORGE_EXPERIMENTAL_WINDOWS, undefined);
    assert.equal(resolved.env.RUSTUP_TOOLCHAIN, '1.101.0');

    const overridden = resolveCargo(
      {
        MAKA_USE_FORGE: '1',
        MAKA_FORGE_HOME: home,
        FORGE_HOME: '/ignored',
        FORGE_THREADS: '4',
        FORGE_EXPERIMENTAL_WINDOWS: '0',
        RUSTUP_TOOLCHAIN: 'stable',
      },
      'win32',
    );
    assert.equal(overridden.command, join(home, 'bin', 'forge.exe'));
    assert.equal(overridden.env.FORGE_HOME, resolve(home));
    assert.equal(overridden.env.FORGE_THREADS, '4');
    assert.equal(overridden.env.FORGE_EXPERIMENTAL_WINDOWS, '0');
    assert.equal(overridden.env.RUSTUP_TOOLCHAIN, 'stable');

    const windows = resolveCargo({ MAKA_USE_FORGE: '1', FORGE_HOME: home }, 'win32');
    assert.equal(windows.env.FORGE_EXPERIMENTAL_WINDOWS, '1');
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
});
