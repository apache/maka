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

import { execFileSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { homedir, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { LOCAL_DEV_CODESIGN_IDENTITY, parseCodesignIdentity } from './build-cli.mjs';

const LOGIN_KEYCHAIN = join(homedir(), 'Library', 'Keychains', 'login.keychain-db');

function existingIdentity(name, keychain) {
  const args = ['find-identity', '-p', 'codesigning'];
  if (keychain) args.push(keychain);
  const output = execFileSync('/usr/bin/security', args, {
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'ignore'],
  });
  return parseCodesignIdentity(output, name);
}

function opensslConfig(name) {
  return [
    '[req]',
    'distinguished_name = dn',
    'x509_extensions = v3_codesign',
    'prompt = no',
    '',
    '[dn]',
    `CN = ${name}`,
    '',
    '[v3_codesign]',
    'basicConstraints = critical,CA:FALSE',
    'keyUsage = critical,digitalSignature',
    'extendedKeyUsage = critical,codeSigning',
    '',
  ].join('\n');
}

/**
 * Create a stable local self-signed macOS Code Signing certificate so rebuilds
 * of `Maka.app` keep TCC privacy grants (Screen Recording, Accessibility,
 * Microphone) instead of invalidating them on every ad-hoc CDHash change.
 */
export async function setupDevSigning({
  name = LOCAL_DEV_CODESIGN_IDENTITY,
  keychain = LOGIN_KEYCHAIN,
  trust = true,
} = {}) {
  if (process.platform !== 'darwin') {
    console.log('Local macOS code-signing setup is only needed on macOS.');
    return null;
  }

  const existing = existingIdentity(name, keychain);
  if (existing) {
    console.log(`Code-signing identity "${name}" already exists (${existing}).`);
    console.log('Local builds will use it automatically unless MAKA_CODESIGN_IDENTITY is set.');
    return existing;
  }

  const work = await mkdtemp(join(tmpdir(), 'maka-dev-signing-'));
  try {
    const config = join(work, 'openssl.cnf');
    const key = join(work, 'dev.key');
    const cert = join(work, 'dev.crt');
    const p12 = join(work, 'dev.p12');
    const password = randomBytes(24).toString('hex');

    await writeFile(config, opensslConfig(name));
    execFileSync(
      '/usr/bin/openssl',
      [
        'req',
        '-x509',
        '-newkey',
        'rsa:2048',
        '-days',
        '3650',
        '-keyout',
        key,
        '-out',
        cert,
        '-nodes',
        '-config',
        config,
      ],
      { stdio: ['ignore', 'ignore', 'pipe'] },
    );
    execFileSync(
      '/usr/bin/openssl',
      [
        'pkcs12',
        '-export',
        '-in',
        cert,
        '-inkey',
        key,
        '-out',
        p12,
        '-passout',
        `pass:${password}`,
      ],
      { stdio: ['ignore', 'ignore', 'pipe'] },
    );
    execFileSync(
      '/usr/bin/security',
      ['import', p12, '-k', keychain, '-P', password, '-T', '/usr/bin/codesign'],
      { stdio: 'inherit' },
    );

    if (trust) {
      try {
        execFileSync(
          '/usr/bin/security',
          ['add-trusted-cert', '-r', 'trustRoot', '-p', 'codeSign', '-k', keychain, cert],
          { stdio: 'inherit' },
        );
      } catch {
        console.warn(
          `Warning: could not mark "${name}" as trusted for Code Signing; ` +
            `local builds will still bind TCC grants to the certificate hash.`,
        );
      }
    }
  } finally {
    await rm(work, { recursive: true, force: true });
  }

  const created = existingIdentity(name, keychain);
  if (!created) {
    throw new Error(`Imported "${name}", but security find-identity did not report it.`);
  }
  console.log(`Created local code-signing identity "${name}" (${created}).`);
  console.log('Local builds (just build / just run) will now use it automatically.');
  console.log(
    'If macOS still holds a stale ad-hoc Screen Recording grant, reset only the matching bundle ID once before rebuilding:',
  );
  console.log(
    '  dev build (just run / just build):       tccutil reset ScreenCapture org.apache.maka.desktop.dev',
  );
  console.log(
    '  local release build (just build --release): tccutil reset ScreenCapture org.apache.maka.desktop',
  );
  return created;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    await setupDevSigning();
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
