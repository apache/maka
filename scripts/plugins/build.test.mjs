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
import { execFile } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);
const repo = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const buildScript = resolve(repo, 'scripts/plugins/build.mjs');

async function writePlugin(root, { skills, includeEntry = true, addSymlink = false }) {
  await mkdir(join(root, 'skills/alpha/references'), { recursive: true });
  await writeFile(
    join(root, 'package.ts'),
    `export default {
  schemaVersion: 1,
  id: 'community.skill-bundle-test',
  displayName: 'Skill Bundle Test',
  description: 'Test bundling declared skill directories',
  skills: ${JSON.stringify(skills)},
  application: {
    host: {
      implementation: { kind: 'javascript', module: 'host.mjs' },
      configuration: { type: 'object' },
    },
  },
};
`,
  );
  await writeFile(join(root, 'host.ts'), 'export async function activate() { return {}; }\n');
  if (includeEntry) {
    await writeFile(
      join(root, 'skills/alpha/SKILL.md'),
      '---\nname: alpha\ndescription: Bundled alpha skill\n---\nUse alpha.\n',
    );
  }
  await writeFile(join(root, 'skills/alpha/references/guide.md'), 'Alpha reference guide.\n');
  if (addSymlink) {
    await symlink('/etc/hosts', join(root, 'skills/alpha/references/escape.md'));
  }
}

test('build.mjs bundles declared skill directories and records them in bundle-inputs.json', async () => {
  const work = await mkdtemp(join(tmpdir(), 'maka-skill-bundle-'));
  try {
    const pluginDir = join(work, 'plugin-src');
    const outputDir = join(work, 'out');
    await writePlugin(pluginDir, { skills: ['skills/alpha'] });

    await execFileAsync(
      process.execPath,
      [buildScript, '--plugin', pluginDir, '--output', outputDir],
      {
        cwd: repo,
        env: { ...process.env, MAKA_JS_DEPS: process.env.MAKA_JS_DEPS || repo },
      },
    );

    const pkgDir = join(outputDir, 'packages', 'plugin-src');
    const manifest = JSON.parse(await readFile(join(pkgDir, 'maka.extension.json'), 'utf8'));
    assert.deepEqual(manifest.skills, ['skills/alpha']);
    const skillMd = await readFile(join(pkgDir, 'skills/alpha/SKILL.md'), 'utf8');
    assert.match(skillMd, /Bundled alpha skill/);
    const guide = await readFile(join(pkgDir, 'skills/alpha/references/guide.md'), 'utf8');
    assert.equal(guide, 'Alpha reference guide.\n');

    const bundleInputs = JSON.parse(await readFile(join(outputDir, 'bundle-inputs.json'), 'utf8'));
    assert.ok(bundleInputs.includes(join(pluginDir, 'skills/alpha')));
    assert.ok(bundleInputs.includes(join(pluginDir, 'skills/alpha/references')));
    assert.ok(bundleInputs.includes(join(pluginDir, 'skills/alpha/SKILL.md')));
    assert.ok(bundleInputs.includes(join(pluginDir, 'skills/alpha/references/guide.md')));
  } finally {
    await rm(work, { recursive: true, force: true });
  }
});

test('build.mjs rejects missing SKILL.md and symlinks inside declared skill directories', async () => {
  const work = await mkdtemp(join(tmpdir(), 'maka-skill-bundle-err-'));
  try {
    const missingPlugin = join(work, 'missing-entry');
    await writePlugin(missingPlugin, { skills: ['skills/alpha'], includeEntry: false });
    await assert.rejects(
      execFileAsync(
        process.execPath,
        [buildScript, '--plugin', missingPlugin, '--output', join(work, 'out-missing')],
        { cwd: repo, env: { ...process.env, MAKA_JS_DEPS: process.env.MAKA_JS_DEPS || repo } },
      ),
      /missing SKILL\.md/,
    );

    const symlinkPlugin = join(work, 'symlink-entry');
    await writePlugin(symlinkPlugin, { skills: ['skills/alpha'], addSymlink: true });
    await assert.rejects(
      execFileAsync(
        process.execPath,
        [buildScript, '--plugin', symlinkPlugin, '--output', join(work, 'out-symlink')],
        { cwd: repo, env: { ...process.env, MAKA_JS_DEPS: process.env.MAKA_JS_DEPS || repo } },
      ),
      /Symlink is not allowed/,
    );

    const outsideSkills = join(work, 'outside-skills');
    await mkdir(join(outsideSkills, 'alpha'), { recursive: true });
    await writeFile(
      join(outsideSkills, 'alpha/SKILL.md'),
      '---\nname: alpha\ndescription: Escaped\n---\nEscaped.\n',
    );
    const ancestorSymlinkPlugin = join(work, 'ancestor-symlink');
    await mkdir(ancestorSymlinkPlugin, { recursive: true });
    await writeFile(
      join(ancestorSymlinkPlugin, 'package.ts'),
      `export default {
  schemaVersion: 1,
  id: 'community.ancestor-symlink-test',
  displayName: 'Ancestor Symlink Test',
  skills: ['skills/alpha'],
  application: {
    host: {
      implementation: { kind: 'javascript', module: 'host.mjs' },
      configuration: { type: 'object' },
    },
  },
};
`,
    );
    await writeFile(
      join(ancestorSymlinkPlugin, 'host.ts'),
      'export async function activate() { return {}; }\n',
    );
    await symlink(outsideSkills, join(ancestorSymlinkPlugin, 'skills'));
    await assert.rejects(
      execFileAsync(
        process.execPath,
        [buildScript, '--plugin', ancestorSymlinkPlugin, '--output', join(work, 'out-ancestor')],
        { cwd: repo, env: { ...process.env, MAKA_JS_DEPS: process.env.MAKA_JS_DEPS || repo } },
      ),
      /Symlink is not allowed/,
    );
  } finally {
    await rm(work, { recursive: true, force: true });
  }
});
