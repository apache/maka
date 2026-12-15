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
import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const pluginDir = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const repoRoot = resolve(pluginDir, '../../..');
const pluginLocaleDir = join(pluginDir, 'locales');
const manifestLocaleDir = join(repoRoot, 'plugins/shared/manifest-locales');

const manifest = JSON.parse(readFileSync(join(repoRoot, 'locales.manifest.json'), 'utf8'));
const localeTags = manifest.locales.map((l) => l.tag);
const overlays = new Map(manifest.locales.filter((l) => l.overlay).map((l) => [l.tag, l.overlay]));

function extractPlaceholders(str) {
  return [...str.matchAll(/\{([a-zA-Z0-9_]+)\}/g)].map((m) => m[1]).sort();
}

test('channel-dingtalk plugin locales cover all 12 built-in locales with matching placeholders and clean zh-HK overlay', () => {
  const en = JSON.parse(readFileSync(join(pluginLocaleDir, 'en.json'), 'utf8'));
  const enKeys = Object.keys(en).sort();
  assert.ok(enKeys.length >= 60);

  const loaded = new Map([['en', en]]);
  for (const tag of localeTags) {
    if (tag === 'en') continue;
    const data = JSON.parse(readFileSync(join(pluginLocaleDir, `${tag}.json`), 'utf8'));
    loaded.set(tag, data);
    if (!overlays.has(tag)) {
      assert.deepEqual(Object.keys(data).sort(), enKeys, `key mismatch in ${tag}.json`);
    }
    for (const [k, v] of Object.entries(data)) {
      assert.ok(k in en, `unknown key ${k} in ${tag}.json`);
      assert.equal(typeof v, 'string');
      assert.ok(v.trim().length > 0, `empty translation ${k} in ${tag}.json`);
      assert.deepEqual(
        extractPlaceholders(v),
        extractPlaceholders(en[k]),
        `placeholder mismatch for ${k} in ${tag}.json`,
      );
    }
  }

  for (const [tag, parentTag] of overlays) {
    const child = loaded.get(tag);
    const parent = loaded.get(parentTag);
    for (const [k, v] of Object.entries(child)) {
      assert.notEqual(v, parent[k], `${tag}.json key ${k} duplicates parent ${parentTag}.json`);
    }
  }
});

test('shared manifest-locales define maka.channel.dingtalk entries across all 12 built-in locales', () => {
  const requiredKeys = [
    'pkg.maka.channel.dingtalk.description',
    'pkg.maka.channel.dingtalk.displayName',
    'title.DingTalk',
  ];
  for (const tag of localeTags) {
    const data = JSON.parse(readFileSync(join(manifestLocaleDir, `${tag}.json`), 'utf8'));
    if (overlays.has(tag)) {
      const parent = JSON.parse(
        readFileSync(join(manifestLocaleDir, `${overlays.get(tag)}.json`), 'utf8'),
      );
      for (const k of requiredKeys) {
        if (k in data) {
          assert.notEqual(data[k], parent[k], `${tag} duplicates parent for ${k}`);
        }
      }
    } else {
      for (const k of requiredKeys) {
        assert.equal(typeof data[k], 'string', `missing ${k} in manifest-locales/${tag}.json`);
        assert.ok(data[k].trim().length > 0);
      }
    }
  }
});
