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
const manifest = JSON.parse(readFileSync(join(repoRoot, 'locales.manifest.json'), 'utf8'));
const localeDir = join(pluginDir, 'locales');
const manifestLocaleDir = join(repoRoot, 'plugins/shared/manifest-locales');

function placeholders(str) {
  return [...str.matchAll(/\{([a-zA-Z0-9_]+)\}/g)].map((m) => m[1]).sort();
}

test('channel-slack locales satisfy all 12 built-in locales, placeholder parity, and zh-HK overlay rules', () => {
  const loaded = new Map();
  for (const entry of manifest.locales) {
    const data = JSON.parse(readFileSync(join(localeDir, `${entry.tag}.json`), 'utf8'));
    loaded.set(entry.tag, data);
  }
  const base = loaded.get('en');
  assert.ok(base && Object.keys(base).length > 30);

  for (const entry of manifest.locales) {
    const map = loaded.get(entry.tag);
    assert.ok(map && typeof map === 'object', `Missing locale ${entry.tag}`);
    for (const [key, value] of Object.entries(map)) {
      assert.equal(typeof value, 'string', `${entry.tag}[${key}] must be string`);
      assert.ok(value.trim().length > 0, `${entry.tag}[${key}] must be non-empty`);
      assert.ok(key in base, `${entry.tag} has unknown key ${key}`);
      assert.deepEqual(
        placeholders(value),
        placeholders(base[key]),
        `${entry.tag}[${key}] placeholder mismatch`,
      );
    }
    if (entry.overlay) {
      const parent = loaded.get(entry.overlay);
      for (const [key, value] of Object.entries(map)) {
        assert.notEqual(
          value,
          parent[key],
          `Overlay ${entry.tag}[${key}] duplicates parent ${entry.overlay}`,
        );
      }
    } else if (entry.tag !== 'en') {
      for (const key of Object.keys(base)) {
        assert.ok(key in map, `${entry.tag} missing key ${key}`);
      }
    }
  }
});

test('shared manifest-locales define maka.channel.slack entries across all 12 built-in locales', () => {
  const loaded = new Map();
  for (const entry of manifest.locales) {
    const data = JSON.parse(readFileSync(join(manifestLocaleDir, `${entry.tag}.json`), 'utf8'));
    loaded.set(entry.tag, data);
  }
  const requiredKeys = [
    'pkg.maka.channel.slack.description',
    'pkg.maka.channel.slack.displayName',
    'title.Slack',
  ];
  for (const entry of manifest.locales) {
    const map = loaded.get(entry.tag);
    if (entry.overlay) {
      const parent = loaded.get(entry.overlay);
      for (const key of requiredKeys) {
        if (key in map) {
          assert.notEqual(
            map[key],
            parent[key],
            `Overlay ${entry.tag}[${key}] duplicates parent ${entry.overlay}`,
          );
        }
      }
    } else {
      for (const key of requiredKeys) {
        assert.equal(typeof map[key], 'string', `${entry.tag} missing ${key}`);
        assert.ok(map[key].trim().length > 0, `${entry.tag}[${key}] must be non-empty`);
      }
    }
  }
});
