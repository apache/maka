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
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, isAbsolute, join, resolve, win32 as win32Path } from 'node:path';
import { fileURLToPath } from 'node:url';
import { buildPdfViewerAssets } from '../../workbench/scripts/build-pdf-viewer.mjs';

const STRIPPED_OUTER_CARGO_KEYS = new Set([
  'CARGO_ENCODED_RUSTFLAGS',
  'RUSTFLAGS',
  'CARGO_MAKEFLAGS',
  'CARGO_BUILD_TARGET',
  'CARGO_TARGET_DIR',
  'CARGO_BUILD_BUILD_DIR',
  'RUSTC_WRAPPER',
  'CARGO_BUILD_RUSTC_WRAPPER',
  'RUSTC_WORKSPACE_WRAPPER',
  'CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER',
  'RUSTDOC',
]);

function envEntry(env, targetKey) {
  const lower = targetKey.toLowerCase();
  const key = Object.keys(env).find((candidate) => candidate.toLowerCase() === lower);
  return key ? [key, env[key]] : [null, undefined];
}

function normalizePathEntry(entry, platform) {
  const normalized = platform === 'win32' ? win32Path.normalize(entry) : entry;
  const trimmed = normalized.replace(/[\\/]+$/u, '');
  return platform === 'win32' ? trimmed.toLowerCase() : trimmed;
}

/**
 * Isolate nested NSH Cargo builds (host nsh-cli and wasm32 web runtime) from
 * outer Cargo build flags and Forge session/wrapper state.
 *
 * When invoked from maka-server-web's build.rs under a Forge-wrapped outer
 * build, inheriting RUSTC_WRAPPER, __FORGE_SESSION, and FORGE_LTO=auto causes
 * LLVM-linked host units inside nsh-cli to write `eager` into the outer
 * Forge session log and abort Pass 1, forcing Forge to rebuild the entire
 * outer Maka workspace from scratch.
 */
export function nshTargetDirectory(sourceEnv = process.env, nshRoot, platform = process.platform) {
  const configured = sourceEnv.MAKA_NSH_TARGET_DIR?.trim();
  if (!configured) return join(nshRoot, 'target');
  const absolute = platform === 'win32' ? win32Path.isAbsolute(configured) : isAbsolute(configured);
  if (!absolute) {
    throw new Error(`MAKA_NSH_TARGET_DIR must be an absolute path (got ${configured})`);
  }
  return resolve(configured);
}

export function nestedCargoConfig(
  sourceEnv = process.env,
  { platform = process.platform, llvmDir = null } = {},
) {
  const env = { ...sourceEnv };
  const [, forgeCargo] = envEntry(env, 'FORGE_CARGO');
  const [cargoKey, existingCargo] = envEntry(env, 'CARGO');
  const [, forgeHome] = envEntry(env, 'FORGE_HOME');
  const forgeBin = forgeHome?.trim()
    ? normalizePathEntry(
        platform === 'win32'
          ? `${forgeHome.trim().replace(/[\\/]+$/u, '')}\\bin`
          : `${forgeHome.trim().replace(/\/+$/u, '')}/bin`,
        platform,
      )
    : null;
  const existingCargoTrimmed = existingCargo?.trim() || '';
  const existingCargoDir = existingCargoTrimmed
    ? normalizePathEntry(existingCargoTrimmed.replace(/[\\/][^\\/]+$/u, ''), platform)
    : null;
  const cargoPointsToForge = Boolean(forgeBin && existingCargoDir === forgeBin);
  const cargoBin =
    forgeCargo?.trim() || (!cargoPointsToForge ? existingCargoTrimmed : '') || 'cargo';

  for (const key of Object.keys(env)) {
    const upper = key.toUpperCase();
    if (STRIPPED_OUTER_CARGO_KEYS.has(upper) || /^(?:__)?FORGE_/u.test(upper)) {
      delete env[key];
    }
  }
  if (forgeCargo?.trim()) {
    if (cargoKey && cargoKey !== 'CARGO') delete env[cargoKey];
    env.CARGO = cargoBin;
  } else if (cargoPointsToForge && cargoKey) {
    delete env[cargoKey];
  }

  const sep = platform === 'win32' ? ';' : ':';
  const [existingPathKey, existingPath] = envEntry(env, 'PATH');
  const pathKey = existingPathKey ?? 'PATH';
  let pathEntries = existingPath ? existingPath.split(sep).filter(Boolean) : [];
  if (forgeBin) {
    pathEntries = pathEntries.filter((entry) => normalizePathEntry(entry, platform) !== forgeBin);
  }
  if (llvmDir) {
    pathEntries = [llvmDir, ...pathEntries];
  }
  if (existingPathKey || llvmDir) {
    env[pathKey] = pathEntries.join(sep);
  }

  return { cargoBin, env };
}

async function main() {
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

  if (process.env.NSH_BIN && process.env.MAKA_NSH_TARGET_DIR?.trim()) {
    throw new Error('MAKA_NSH_TARGET_DIR cannot be combined with NSH_BIN');
  }
  const nshTargetDir = nshTargetDirectory(process.env, nshRoot);
  const { cargoBin, env } = nestedCargoConfig(process.env, { llvmDir: rustupLlvmBinDir() });
  if (process.env.MAKA_NSH_TARGET_DIR?.trim()) env.CARGO_TARGET_DIR = nshTargetDir;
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

  const defaultNshBin = join(
    nshTargetDir,
    'debug',
    process.platform === 'win32' ? 'nsh.exe' : 'nsh',
  );
  const nshBin = process.env.NSH_BIN || defaultNshBin;
  if (!process.env.NSH_BIN) {
    // Always delegate to Cargo freshness so edits to nsh-cli / nsh-platform-web take effect.
    const buildCli = spawnSync(
      cargoBin,
      ['build', '--manifest-path', join(nshRoot, 'Cargo.toml'), '-p', 'nsh-cli', '--bin', 'nsh'],
      { stdio: 'inherit', env },
    );
    if (buildCli.status !== 0) process.exit(buildCli.status ?? 1);
  }

  const rawInputsPath = inputsOut ?? join(outDir, '.nsh-bundle-inputs.json');
  env.NSH_ASSET_ROOT = repoRoot;
  env.NSH_BUNDLE_INPUTS_OUT = rawInputsPath;

  const pkg = spawnSync(nshBin, ['package', appDir, '--target', 'web', '-o', outDir], {
    stdio: 'inherit',
    env,
  });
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
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await main();
}
