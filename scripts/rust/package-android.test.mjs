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
import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import {
  androidManifestXml,
  findAndroidBuildTools,
  resolveSigning,
  validateVersionCode,
  validateVersionName,
  verifyElfProgramHeaders,
} from './package-android.mjs';

test('verifyElfProgramHeaders enforces packed Android relocations and 16 KB LOAD alignment', () => {
  const validObjdump = [
    'Program Header:',
    '    PHDR off    0x0000000000000040 vaddr 0x0000000000000040 paddr 0x0000000000000040 align 2**3',
    '    LOAD off    0x0000000000000000 vaddr 0x0000000000000000 paddr 0x0000000000000000 align 2**14',
    '    LOAD off    0x0000000000040000 vaddr 0x0000000000040000 paddr 0x0000000000040000 align 0x4000',
    'Dynamic Section:',
    '  ANDROID_RELA         0x0000000000008000',
  ].join('\n');
  assert.doesNotThrow(() => verifyElfProgramHeaders(validObjdump));

  assert.throws(
    () =>
      verifyElfProgramHeaders(
        '    LOAD off 0x0 align 2**12\nDynamic Section:\n  ANDROID_RELA 0x100\n',
      ),
    /16 KB page aligned/,
  );
  assert.throws(
    () => verifyElfProgramHeaders('    LOAD off 0x0 align 2**14\nDynamic Section:\n'),
    /packed Android dynamic relocations/,
  );
  assert.throws(
    () => verifyElfProgramHeaders('Dynamic Section:\n  ANDROID_RELA 0x100\n'),
    /no ELF LOAD program headers/,
  );
});

test('androidManifestXml injects validated versionCode and versionName and toggles debug cleartext', () => {
  const relXml = androidManifestXml(false, { versionCode: '42', versionName: '0.4.0' });
  assert.match(relXml, /android:versionCode="42"/);
  assert.match(relXml, /android:versionName="0\.4\.0"/);
  assert.doesNotMatch(relXml, /usesCleartextTraffic/);

  const dbgXml = androidManifestXml(true, {
    versionCode: '7',
    versionName: '0.4.0-nightly.20261226.7',
  });
  assert.match(dbgXml, /android:versionCode="7"/);
  assert.match(dbgXml, /android:versionName="0\.4\.0-nightly\.20261226\.7"/);
  assert.match(dbgXml, /android:usesCleartextTraffic="true"/);

  assert.throws(() => validateVersionCode('0'), /positive integer/);
  assert.throws(() => validateVersionCode('abc'), /positive integer/);
  assert.throws(() => validateVersionCode('2100000001'), /<= 2100000000/);
  assert.throws(() => validateVersionName('0.4.0"<evil>'), /Invalid --version-name/);
});

test('resolveSigning fails closed for release and sign-apk unless explicitly configured', () => {
  const stubDebug = () => '/tmp/fake-debug.keystore';

  assert.throws(
    () => resolveSigning('release', {}, { env: {}, ensureDebug: stubDebug }),
    /refusing to sign with debug\.keystore/,
  );
  assert.throws(
    () => resolveSigning('release', { 'sign-apk': 'in.apk' }, { env: {}, ensureDebug: stubDebug }),
    /refusing to sign with debug\.keystore/,
  );
  assert.equal(
    resolveSigning('release', { unsigned: true }, { env: {}, ensureDebug: stubDebug }),
    null,
  );
  assert.throws(
    () =>
      resolveSigning(
        'release',
        { unsigned: true, 'sign-apk': 'in.apk' },
        { env: {}, ensureDebug: stubDebug },
      ),
    /--unsigned cannot be combined with --sign-apk/,
  );

  const devExplicitCreds = resolveSigning(
    'dev',
    { keystore: '/tmp/custom.keystore', 'key-alias': 'dev-key', 'ks-pass': 'pw', 'key-pass': 'pw' },
    {
      env: {},
      ensureDebug: stubDebug,
      fileExists: (p) => p === '/tmp/custom.keystore',
    },
  );
  assert.deepEqual(devExplicitCreds, {
    keystore: '/tmp/custom.keystore',
    alias: 'dev-key',
    ksPass: 'pw',
    keyPass: 'pw',
    debug: false,
  });
  assert.throws(
    () =>
      resolveSigning(
        'dev',
        { keystore: '/tmp/custom.keystore' },
        { env: {}, ensureDebug: stubDebug },
      ),
    /refusing to sign with debug\.keystore/,
  );

  const releaseCreds = resolveSigning(
    'release',
    {},
    {
      env: {
        ANDROID_KEYSTORE_PATH: '/tmp/release.keystore',
        ANDROID_KEY_ALIAS: 'maka',
        ANDROID_KEYSTORE_PASSWORD: 'store-secret',
        ANDROID_KEY_PASSWORD: 'key-secret',
      },
      ensureDebug: stubDebug,
      fileExists: (p) => p === '/tmp/release.keystore',
    },
  );
  assert.deepEqual(releaseCreds, {
    keystore: '/tmp/release.keystore',
    alias: 'maka',
    ksPass: 'store-secret',
    keyPass: 'key-secret',
    debug: false,
  });
});

test('findAndroidBuildTools prefers ANDROID_BUILD_TOOLS_DIR and skips preview suffixes', (t) => {
  const sdk = mkdtempSync(join(tmpdir(), 'maka-android-sdk-'));
  t.after(() => rmSync(sdk, { recursive: true, force: true }));
  mkdirSync(join(sdk, 'build-tools/35.0.1'), { recursive: true });
  mkdirSync(join(sdk, 'build-tools/36.0.0-rc1'), { recursive: true });

  assert.equal(findAndroidBuildTools(sdk, {}), join(sdk, 'build-tools/35.0.1'));
  assert.equal(
    findAndroidBuildTools(sdk, { ANDROID_BUILD_TOOLS_DIR: join(sdk, 'build-tools/36.0.0-rc1') }),
    join(sdk, 'build-tools/36.0.0-rc1'),
  );
});
