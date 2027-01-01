/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements. See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership. The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License. You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied. See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

import { createRequire } from 'node:module';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { build } from 'esbuild';
import { createCanvas } from '@napi-rs/canvas';
import {
  colors,
  shapes,
  presetID,
} from '../../products/maka/mobile-core/app/state/avatarPresets.ts';

// Compile only the drawing functions. Node's Skia Path2D replaces the NSH native binding.
async function loadArt() {
  const canvas = createRequire(import.meta.url).resolve('@napi-rs/canvas');
  const dir = await mkdtemp(join(tmpdir(), 'maka-preset-'));
  try {
    const outfile = join(dir, 'art.cjs');
    await build({
      stdin: {
        contents: `
          export { face } from './BakaAvatarArt';
          export { createBakaAvatarMotion, sampleBakaAvatarPose } from './bakaAvatarMotion';
        `,
        resolveDir: fileURLToPath(new URL('../../products/maka/workbench/app/', import.meta.url)),
      },
      platform: 'node',
      tsconfigRaw: {},
      bundle: true,
      outfile,
      alias: { nsh: canvas },
      external: [canvas],
    });
    return createRequire(import.meta.url)(outfile);
  } finally {
    await rm(dir, { recursive: true });
  }
}

export async function stageActivityPresets(widget) {
  const { face, createBakaAvatarMotion, sampleBakaAvatarPose } = await loadArt();
  const files = [];
  const size = 44 * 3;
  for (const [shape] of shapes)
    for (const [color] of colors) {
      const preset = { kind: 'preset', shape, color };
      for (const state of ['working', 'waiting']) {
        const canvas = createCanvas(size, size);
        const cx = canvas.getContext('2d');
        cx.scale(size / 24, size / 24);
        const motion = createBakaAvatarMotion(state === 'waiting' ? 'waiting-for-you' : 'thinking');
        face(cx, preset, sampleBakaAvatarPose(motion, true));
        const name = `Baka-${presetID(preset)}-${state}@3x.png`;
        await writeFile(join(widget, name), canvas.toBuffer('image/png'), { flag: 'wx' });
        files.push(name);
      }
    }
  return files;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href)
  await stageActivityPresets(process.argv[2]);
