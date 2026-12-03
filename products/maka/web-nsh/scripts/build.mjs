#!/usr/bin/env node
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

import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const scriptDir = dirname(fileURLToPath(import.meta.url));
const appDir = resolve(scriptDir, '..');
const repoRoot = resolve(appDir, '..', '..', '..');
const nshRoot = join(repoRoot, 'third-party', 'nsh');

const args = process.argv.slice(2);
const outFlag = args.indexOf('--outDir');
const outDir =
  outFlag >= 0 && args[outFlag + 1] ? resolve(args[outFlag + 1]) : join(appDir, 'dist');

function rustupLlvmBinDir() {
  try {
    const sysroot = execFileSync('rustc', ['--print', 'sysroot'], { encoding: 'utf8' }).trim();
    const hostTuple = execFileSync('rustc', ['-vV'], { encoding: 'utf8' }).match(
      /^host:s*(S+)/m,
    )?.[1];
    if (!hostTuple) return null;
    const candidate = join(sysroot, 'lib', 'rustlib', hostTuple, 'bin');
    return existsSync(candidate) ? candidate : null;
  } catch {
    return null;
  }
}

const env = { ...process.env };
const llvmDir = rustupLlvmBinDir();
if (llvmDir) {
  const sep = process.platform === 'win32' ? ';' : ':';
  env.PATH = `${llvmDir}${sep}${env.PATH || ''}`;
}

const nshBin =
  process.env.NSH_BIN ||
  join(nshRoot, 'target', 'debug', process.platform === 'win32' ? 'nsh.exe' : 'nsh');
if (!existsSync(nshBin)) {
  const buildCli = spawnSync(
    'cargo',
    ['build', '--manifest-path', join(nshRoot, 'Cargo.toml'), '-p', 'nsh-cli'],
    { stdio: 'inherit', env },
  );
  if (buildCli.status !== 0) process.exit(buildCli.status ?? 1);
}

const pkg = spawnSync(nshBin, ['package', appDir, '--target', 'web', '-o', outDir], {
  stdio: 'inherit',
  env,
});
process.exit(pkg.status ?? 1);
