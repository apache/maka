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

import { spawn } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';

export function resolveForgeHome(
  env = process.env,
  platform = process.platform,
  fallback = homedir(),
) {
  const configured = env.MAKA_FORGE_HOME || env.FORGE_HOME;
  if (configured) return resolve(configured);
  const base = platform === 'win32' ? env.USERPROFILE || env.HOME : env.HOME || env.USERPROFILE;
  return join(base || fallback, '.forge');
}

export function resolveCargo(env = process.env, platform = process.platform) {
  if (
    !['1', 'true', 'yes', 'on'].includes(
      String(env.MAKA_USE_FORGE ?? '')
        .trim()
        .toLowerCase(),
    )
  ) {
    return { command: 'cargo', env };
  }
  const home = resolveForgeHome(env, platform);
  const forge = join(home, 'bin', platform === 'win32' ? 'forge.exe' : 'forge');
  if (!existsSync(forge)) {
    throw new Error(`MAKA_USE_FORGE requires Forge at ${forge}; run: just setup-forge`);
  }
  const nextEnv = { ...env, FORGE_HOME: home };
  if (!nextEnv.FORGE_THREADS) nextEnv.FORGE_THREADS = '1';
  if (platform === 'win32' && !nextEnv.FORGE_EXPERIMENTAL_WINDOWS) {
    nextEnv.FORGE_EXPERIMENTAL_WINDOWS = '1';
  }
  if (!nextEnv.RUSTUP_TOOLCHAIN) {
    try {
      const manifest = JSON.parse(readFileSync(join(home, 'manifest.json'), 'utf8'));
      if (manifest.rustc_toolchain) nextEnv.RUSTUP_TOOLCHAIN = manifest.rustc_toolchain;
    } catch {
      // Partial installs without a readable manifest use the active toolchain.
    }
  }
  return { command: forge, env: nextEnv };
}

export async function cargoBuild(args, { cwd, env = process.env, command } = {}) {
  const resolved = command ? { command, env } : resolveCargo(env);
  const child = spawn(resolved.command, [...args, '--message-format=json'], {
    cwd,
    env: resolved.env,
    stdio: ['inherit', 'pipe', 'inherit'],
    windowsHide: true,
  });
  const completed = new Promise((resolveRun, reject) => {
    child.once('error', reject);
    child.once('exit', (code, signal) => resolveRun({ code, signal }));
  });
  const artifacts = new Map();
  const buildScripts = new Map();
  try {
    const [result] = await Promise.all([
      completed,
      (async () => {
        for await (const line of createInterface({ input: child.stdout, crlfDelay: Infinity })) {
          const message = JSON.parse(line);
          if (message.reason === 'compiler-message' && message.message.rendered)
            process.stderr.write(message.message.rendered);
          if (message.reason === 'build-script-executed')
            buildScripts.set(message.package_id, resolve(cwd, message.out_dir));
          if (
            message.reason === 'compiler-artifact' &&
            message.target.kind.includes('bin') &&
            message.executable
          )
            artifacts.set(message.target.name, message);
        }
      })(),
    ]);
    return {
      ...result,
      executables: new Map(
        [...artifacts].map(([name, artifact]) => [
          name,
          {
            path: resolve(cwd, artifact.executable),
            outDir: buildScripts.get(artifact.package_id),
          },
        ]),
      ),
    };
  } catch (error) {
    child.kill();
    throw error;
  }
}
