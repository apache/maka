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
import { join } from 'node:path';
import test from 'node:test';
import {
  assertWasmTargetInstalled,
  nshCliBuildEnv,
  prepareWebBuildEnv,
} from '../../products/maka/web-nsh/scripts/build.mjs';

test('assertWasmTargetInstalled fails fast with install hint when wasm32 stdlib is absent', () => {
  const sysroot = '/fake/sysroot';
  const expected = join(sysroot, 'lib', 'rustlib', 'wasm32-unknown-unknown', 'lib');
  assert.throws(
    () => assertWasmTargetInstalled(sysroot, () => false),
    /rustup target add wasm32-unknown-unknown/,
  );
  assert.doesNotThrow(() =>
    assertWasmTargetInstalled(sysroot, (candidate) => candidate === expected),
  );
});

test('nshCliBuildEnv defaults CARGO_PROFILE_DEV_DEBUG to 0 without overriding explicit values', () => {
  assert.equal(nshCliBuildEnv({}).CARGO_PROFILE_DEV_DEBUG, '0');
  assert.equal(nshCliBuildEnv({ CARGO_PROFILE_DEV_DEBUG: '2' }).CARGO_PROFILE_DEV_DEBUG, '2');
});

test('prepareWebBuildEnv strips outer Cargo flags and lock-conflicting target overrides', () => {
  const env = prepareWebBuildEnv(
    {
      PATH: '/usr/bin',
      CARGO_ENCODED_RUSTFLAGS: '-Cfoo',
      RUSTFLAGS: '-Cbar',
      CARGO_MAKEFLAGS: '-j8',
      CARGO_BUILD_TARGET: 'aarch64-apple-darwin',
      CARGO_TARGET_DIR: '/tmp/outer',
      CARGO_BUILD_BUILD_DIR: '/tmp/outer-build',
      KEEP_ME: 'yes',
    },
    {
      platform: 'linux',
      sysroot: null,
    },
  );
  for (const key of [
    'CARGO_ENCODED_RUSTFLAGS',
    'RUSTFLAGS',
    'CARGO_MAKEFLAGS',
    'CARGO_BUILD_TARGET',
    'CARGO_TARGET_DIR',
    'CARGO_BUILD_BUILD_DIR',
  ]) {
    assert.equal(key in env, false, key);
  }
  assert.equal(env.KEEP_ME, 'yes');
});
