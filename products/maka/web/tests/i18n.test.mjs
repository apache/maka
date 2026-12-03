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
import { readdirSync, readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { parseServerInviteLink } from '../../../../plugins/shared/makaServer.ts';
import en from '../locales/en.json' with { type: 'json' };
import { formatInteractionRejection } from '../src/lib/approval.ts';
import { SUPPORTED_LOCALES, translate } from '../src/lib/i18n.ts';

const webRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');

function walkTs(dir, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) walkTs(full, out);
    else if (full.endsWith('.ts') || full.endsWith('.tsx')) out.push(full);
  }
  return out;
}

test('supports all 12 built-in locales with autonyms and translations', () => {
  assert.equal(SUPPORTED_LOCALES.length, 12);
  for (const entry of SUPPORTED_LOCALES) {
    const storage = translate(entry.tag, 'Storage');
    assert.ok(storage.length > 0, `empty translation for ${entry.tag}`);
    const summary = translate(entry.tag, '{sessions} sessions · {messages} messages', {
      sessions: 12,
      messages: 345,
    });
    assert.ok(
      summary.includes('12') && summary.includes('345'),
      `placeholders missing for ${entry.tag}: ${summary}`,
    );
  }
  assert.equal(translate('zh-CN', 'Storage'), '存储管理');
  assert.equal(translate('ja', 'Storage'), 'ストレージ');
  assert.equal(translate('ko', 'Storage'), '저장소');
  assert.equal(translate('de', 'Storage'), 'Speicher');
  assert.equal(translate('fr', 'Storage'), 'Stockage');
  assert.equal(translate('es', 'Storage'), 'Almacenamiento');
  assert.equal(translate('pt-BR', 'Storage'), 'Armazenamento');
  assert.equal(translate('ru', 'Storage'), 'Хранилище');
  assert.equal(translate('it', 'Storage'), 'Archiviazione');
});

test('zh-HK overlay inherits from zh-TW and never falls back to zh-CN simplified', () => {
  // Key with HK-specific override
  assert.equal(translate('zh-HK', 'Network: no access'), '網絡：無存取權限');
  // Key inherited from zh-TW (must use Traditional Chinese, not zh-CN Simplified)
  assert.equal(
    translate('zh-HK', 'Storage by computer'),
    translate('zh-TW', 'Storage by computer'),
  );
  assert.notEqual(
    translate('zh-HK', 'Storage by computer'),
    translate('zh-CN', 'Storage by computer'),
  );
});

test('every tr() key in web src exists in locales/en.json', () => {
  const missing = [];
  for (const file of walkTs(join(webRoot, 'src'))) {
    const src = readFileSync(file, 'utf8');
    for (const m of src.matchAll(/\btr\(\s*(['"])((?:\\.|(?!\1).)*)\1/gs)) {
      const key = m[2].replace(/\\'/g, "'").replace(/\\"/g, '"');
      if (!(key in en)) missing.push({ file, key });
    }
  }
  assert.deepEqual(missing, []);
});

test('dynamic approval rejection and invite parsing error keys are localized across locales', () => {
  const reasons = [
    'not_your_child',
    'human_action_required',
    'authorization_changed',
    'permission_requests_disabled',
    'closed',
    'unavailable',
    'invalid_answer',
    'unsupported',
    'custom_reason',
  ];
  let inviteErrorMessage = '';
  try {
    parseServerInviteLink('maka://server/v1?broken=1');
  } catch (err) {
    inviteErrorMessage = err instanceof Error ? err.message : String(err);
  }
  assert.ok(inviteErrorMessage in en, `missing invite error key: ${inviteErrorMessage}`);
  for (const tag of ['zh-CN', 'zh-TW', 'ja', 'ko', 'de', 'fr', 'es', 'pt-BR', 'ru', 'it']) {
    const tr = (k, p) => translate(tag, k, p);
    for (const reason of reasons) {
      const enText = formatInteractionRejection(reason, (k, p) => translate('en', k, p));
      const locText = formatInteractionRejection(reason, tr);
      assert.notEqual(locText, enText, `untranslated rejection ${reason} in ${tag}`);
    }
    assert.notEqual(
      translate(tag, inviteErrorMessage),
      inviteErrorMessage,
      `untranslated invite error in ${tag}`,
    );
  }
});
