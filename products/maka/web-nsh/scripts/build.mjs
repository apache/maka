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
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const scriptDir = dirname(fileURLToPath(import.meta.url));
const appDir = resolve(scriptDir, '..');
const repoRoot = resolve(appDir, '..', '..', '..');
const nshRoot = join(repoRoot, 'third-party', 'nsh');

const STRIPPED_CARGO_ENV_VARS = [
  'CARGO_ENCODED_RUSTFLAGS',
  'RUSTFLAGS',
  'CARGO_MAKEFLAGS',
  'CARGO_BUILD_TARGET',
  'CARGO_TARGET_DIR',
  'CARGO_BUILD_BUILD_DIR',
];

export function rustcSysroot(exec = execFileSync) {
  try {
    return exec('rustc', ['--print', 'sysroot'], { encoding: 'utf8' }).trim() || null;
  } catch {
    return null;
  }
}

export function rustupLlvmBinDir(sysroot, exec = execFileSync, exists = existsSync) {
  if (!sysroot) return null;
  try {
    const hostTuple = exec('rustc', ['-vV'], { encoding: 'utf8' }).match(/^host:\s*(\S+)/m)?.[1];
    if (!hostTuple) return null;
    const candidate = join(sysroot, 'lib', 'rustlib', hostTuple, 'bin');
    return exists(candidate) ? candidate : null;
  } catch {
    return null;
  }
}

export function assertWasmTargetInstalled(sysroot, exists = existsSync) {
  if (!sysroot) return;
  const wasmLibDir = join(sysroot, 'lib', 'rustlib', 'wasm32-unknown-unknown', 'lib');
  if (!exists(wasmLibDir)) {
    throw new Error(
      `Missing Rust target wasm32-unknown-unknown in sysroot ${sysroot}. Run: rustup target add wasm32-unknown-unknown`,
    );
  }
}

// third-party/nsh does not cap dev debuginfo; default the internal bundler CLI
// to debug=0 so local builds avoid gigabytes of unused DWARF artifacts.
export function nshCliBuildEnv(env) {
  return {
    ...env,
    CARGO_PROFILE_DEV_DEBUG: env.CARGO_PROFILE_DEV_DEBUG ?? '0',
  };
}

export function prepareWebBuildEnv(
  baseEnv = process.env,
  {
    platform = process.platform,
    sysroot = rustcSysroot(),
    exec = execFileSync,
    spawn = spawnSync,
    exists = existsSync,
  } = {},
) {
  const env = { ...baseEnv };
  // Strip outer Cargo host-target flags and build-dir overrides when invoked from
  // a Cargo build.rs so nsh's nested builds do not inherit macOS/Linux rustflags
  // or deadlock on the outer workspace's Cargo build lock.
  for (const key of STRIPPED_CARGO_ENV_VARS) {
    delete env[key];
  }
  const llvmDir = rustupLlvmBinDir(sysroot, exec, exists);
  if (llvmDir) {
    const sep = platform === 'win32' ? ';' : ':';
    const pathKey = Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
    env[pathKey] = `${llvmDir}${sep}${env[pathKey] || ''}`;
  }
  if (platform === 'darwin' && !env.CC_wasm32_unknown_unknown) {
    const probe = spawn(
      'clang',
      ['--target=wasm32-unknown-unknown', '-x', 'c', '-c', '/dev/null', '-o', '/dev/null'],
      { stdio: 'ignore', env },
    );
    if (probe.status !== 0) {
      for (const candidate of ['/opt/homebrew/opt/llvm/bin', '/usr/local/opt/llvm/bin']) {
        const clangBin = join(candidate, 'clang');
        if (exists(clangBin)) {
          env.CC_wasm32_unknown_unknown = clangBin;
          const arBin = join(candidate, 'llvm-ar');
          if (!env.AR_wasm32_unknown_unknown && exists(arBin)) {
            env.AR_wasm32_unknown_unknown = arBin;
          }
          break;
        }
      }
    }
  }
  return env;
}

function flagValue(args, name) {
  const idx = args.indexOf(name);
  return idx >= 0 && args[idx + 1] ? resolve(args[idx + 1]) : null;
}

function main(args = process.argv.slice(2)) {
  const outDir = flagValue(args, '--outDir') ?? join(appDir, 'dist');
  const inputsOut = flagValue(args, '--inputsOut');
  const watchOut = flagValue(args, '--watchOut');

  const sysroot = rustcSysroot();
  assertWasmTargetInstalled(sysroot);
  const env = prepareWebBuildEnv(process.env, { sysroot });

  const wbAssetsDir = resolve(appDir, '../workbench/app/assets');
  const webAssetsDir = resolve(appDir, 'assets');
  mkdirSync(webAssetsDir, { recursive: true });
  for (const entry of readdirSync(wbAssetsDir)) {
    const src = join(wbAssetsDir, entry);
    const dst = join(webAssetsDir, entry);
    if (!existsSync(dst) || Buffer.compare(readFileSync(src), readFileSync(dst)) !== 0) {
      copyFileSync(src, dst);
    }
  }

  const defaultNshBin = join(
    nshRoot,
    'target',
    'debug',
    process.platform === 'win32' ? 'nsh.exe' : 'nsh',
  );
  const nshBin = process.env.NSH_BIN || defaultNshBin;
  if (!process.env.NSH_BIN) {
    // Always delegate to Cargo freshness so edits to nsh-cli / nsh-platform-web take effect.
    const buildCli = spawnSync(
      'cargo',
      ['build', '--manifest-path', join(nshRoot, 'Cargo.toml'), '-p', 'nsh-cli', '--bin', 'nsh'],
      { stdio: 'inherit', env: nshCliBuildEnv(env) },
    );
    if (buildCli.status !== 0) process.exit(buildCli.status ?? 1);
  }

  const rawInputsPath = inputsOut ?? join(outDir, '.nsh-bundle-inputs.json');
  env.NSH_BUNDLE_INPUTS_OUT = rawInputsPath;

  // products/maka/web/build.rs embeds only .gz sidecars and discards .br;
  // skip Brotli 11 precompression here to avoid >1 minute of unused work per build.
  const pkg = spawnSync(
    nshBin,
    ['package', appDir, '--target', 'web', '--precompress', 'gzip', '-o', outDir],
    {
      stdio: 'inherit',
      env,
    },
  );
  if (pkg.status !== 0) process.exit(pkg.status ?? 1);

  let bundledInputs = [];
  if (existsSync(rawInputsPath)) {
    const parsed = JSON.parse(readFileSync(rawInputsPath, 'utf8'));
    if (!Array.isArray(parsed)) {
      throw new Error(`Expected array of bundled input paths in ${rawInputsPath}`);
    }
    bundledInputs = parsed;
  }
  if (watchOut) {
    mkdirSync(dirname(watchOut), { recursive: true });
    writeFileSync(watchOut, `${bundledInputs.join('\n')}\n`, 'utf8');
  }
  if (!inputsOut && existsSync(rawInputsPath)) {
    rmSync(rawInputsPath, { force: true });
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    main();
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  }
}
