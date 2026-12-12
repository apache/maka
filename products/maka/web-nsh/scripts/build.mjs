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
import { fileURLToPath } from 'node:url';
import { buildPdfViewerAssets } from '../../workbench/scripts/build-pdf-viewer.mjs';

const scriptDir = dirname(fileURLToPath(import.meta.url));
const appDir = resolve(scriptDir, '..');
const repoRoot = resolve(appDir, '..', '..', '..');
const nshRoot = join(repoRoot, 'third-party', 'nsh');
const rustc = process.env.RUSTC || 'rustc';

const args = process.argv.slice(2);
function flagValue(name) {
  const idx = args.indexOf(name);
  return idx >= 0 && args[idx + 1] ? resolve(args[idx + 1]) : null;
}

const outDir = flagValue('--outDir') ?? join(appDir, 'dist');
const inputsOut = flagValue('--inputsOut');
const watchOut = flagValue('--watchOut');

function assertWasmTargetInstalled() {
  let wasmLibDir;
  try {
    wasmLibDir = execFileSync(
      rustc,
      ['--print', 'target-libdir', '--target', 'wasm32-unknown-unknown'],
      { encoding: 'utf8' },
    ).trim();
  } catch {
    return;
  }
  if (wasmLibDir && !existsSync(wasmLibDir)) {
    console.error(
      `Missing Rust target wasm32-unknown-unknown (${wasmLibDir}). Run: rustup target add wasm32-unknown-unknown`,
    );
    process.exit(1);
  }
}

function rustupLlvmBinDir() {
  try {
    const sysroot = execFileSync(rustc, ['--print', 'sysroot'], { encoding: 'utf8' }).trim();
    const hostTuple = execFileSync(rustc, ['-vV'], { encoding: 'utf8' }).match(
      /^host:\s*(\S+)/m,
    )?.[1];
    if (!hostTuple) return null;
    const candidate = join(sysroot, 'lib', 'rustlib', hostTuple, 'bin');
    return existsSync(candidate) ? candidate : null;
  } catch {
    return null;
  }
}

if (!process.env.NSH_BIN && !process.env.NSH_RUNTIME) {
  assertWasmTargetInstalled();
}

const env = { ...process.env };
// Strip outer Cargo host-target flags and build-dir overrides when invoked from
// a Cargo build.rs so nsh's nested builds do not inherit macOS/Linux rustflags
// or deadlock on the outer workspace's Cargo build lock.
for (const key of [
  'CARGO_ENCODED_RUSTFLAGS',
  'RUSTFLAGS',
  'CARGO_MAKEFLAGS',
  'CARGO_BUILD_TARGET',
  'CARGO_TARGET_DIR',
  'CARGO_BUILD_BUILD_DIR',
]) {
  delete env[key];
}
const llvmDir = rustupLlvmBinDir();
if (llvmDir) {
  const sep = process.platform === 'win32' ? ';' : ':';
  const pathKey = Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
  env[pathKey] = `${llvmDir}${sep}${env[pathKey] || ''}`;
}
if (process.platform === 'darwin' && !env.CC_wasm32_unknown_unknown) {
  const probe = spawnSync(
    'clang',
    ['--target=wasm32-unknown-unknown', '-x', 'c', '-c', '/dev/null', '-o', '/dev/null'],
    { stdio: 'ignore', env },
  );
  if (probe.status !== 0) {
    for (const candidate of ['/opt/homebrew/opt/llvm/bin', '/usr/local/opt/llvm/bin']) {
      const clangBin = join(candidate, 'clang');
      if (existsSync(clangBin)) {
        env.CC_wasm32_unknown_unknown = clangBin;
        const arBin = join(candidate, 'llvm-ar');
        if (!env.AR_wasm32_unknown_unknown && existsSync(arBin)) {
          env.AR_wasm32_unknown_unknown = arBin;
        }
        break;
      }
    }
  }
}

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
    { stdio: 'inherit', env },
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

const bundleDir = join(outDir, 'Maka');
const assetRoot = existsSync(bundleDir) ? bundleDir : outDir;
const { inputs: pdfInputs } = await buildPdfViewerAssets({
  outDir: join(assetRoot, 'pdf-viewer'),
  includeClassicWorker: true,
  gzip: true,
});

let bundledInputs = [];
if (existsSync(rawInputsPath)) {
  const parsed = JSON.parse(readFileSync(rawInputsPath, 'utf8'));
  if (!Array.isArray(parsed)) {
    throw new Error(`Expected array of bundled input paths in ${rawInputsPath}`);
  }
  bundledInputs = parsed;
}
bundledInputs = [...new Set([...bundledInputs, ...pdfInputs])].sort();
if (inputsOut) {
  mkdirSync(dirname(inputsOut), { recursive: true });
  writeFileSync(inputsOut, `${JSON.stringify(bundledInputs, null, 2)}\n`, 'utf8');
}
if (watchOut) {
  mkdirSync(dirname(watchOut), { recursive: true });
  writeFileSync(watchOut, `${bundledInputs.join('\n')}\n`, 'utf8');
}
if (!inputsOut && existsSync(rawInputsPath)) {
  rmSync(rawInputsPath, { force: true });
}
