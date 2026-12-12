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
import test from 'node:test';
import { isEntryScopeable, matchScopePrefix } from '../app/quick-scope.ts';
import { linkInlineScopes } from '../../../../plugins/application/quick-library/library.ts';

function makeEntries(overrides = {}) {
  return [
    {
      key: 'quick-chat-ui/tool/bot',
      alias: overrides.botAlias,
      keywords: ['bot', 'Maka Bot', '助手'],
      scopeable: isEntryScopeable({ run: () => {}, scopeable: true }),
      item: { id: 'bot' },
    },
    {
      key: 'calculator-ui/tool/calc',
      alias: overrides.calcAlias,
      keywords: ['calc', 'calculator', '计算器', '计算'],
      scopeable: isEntryScopeable({}),
      item: { id: 'calc' },
    },
    {
      key: 'applications-ui/tool/search',
      alias: overrides.appAlias,
      keywords: ['app', 'apps', '应用'],
      scopeable: isEntryScopeable({}),
      item: { id: 'app' },
    },
    {
      key: 'file-search-ui/tool/search',
      alias: overrides.fileAlias,
      keywords: ['f', 'file', '文件'],
      scopeable: isEntryScopeable({}),
      item: { id: 'file' },
    },
    {
      key: 'screenshot-ui/tool/capture',
      alias: overrides.screenshotAlias,
      keywords: ['screenshot', 'capture', '截图'],
      scopeable: isEntryScopeable({ run: () => {} }),
      item: { id: 'screenshot' },
    },
    {
      key: 'dictation-ui/tool/start',
      alias: overrides.dictationAlias,
      keywords: ['dictate', 'dictation', '听写'],
      scopeable: isEntryScopeable({ run: () => {} }),
      item: { id: 'dictation' },
    },
  ];
}

function makeInlineScopes(items) {
  return linkInlineScopes(items).map((scope) => ({
    key: `quick-library-ui/links/${scope.id}`,
    alias: scope.alias,
    triggers: scope.triggers,
    item: scope,
  }));
}

test('bot and calc enter scope pills while pure action commands do not', () => {
  const entries = makeEntries({ screenshotAlias: 'ss', dictationAlias: 'mic' });

  const botEn = matchScopePrefix('bot summarize today', entries, []);
  assert.equal(botEn?.kind, 'entry');
  assert.equal(botEn?.candidate.item.id, 'bot');
  assert.equal(botEn?.rest, 'summarize today');

  const botZh = matchScopePrefix('助手 帮我看看', entries, []);
  assert.equal(botZh?.kind, 'entry');
  assert.equal(botZh?.candidate.item.id, 'bot');
  assert.equal(botZh?.rest, '帮我看看');

  const botEmpty = matchScopePrefix('bot ', entries, []);
  assert.equal(botEmpty?.kind, 'entry');
  assert.equal(botEmpty?.candidate.item.id, 'bot');
  assert.equal(botEmpty?.rest, '');

  const calcEn = matchScopePrefix('calc 12 * 34', entries, []);
  assert.equal(calcEn?.kind, 'entry');
  assert.equal(calcEn?.candidate.item.id, 'calc');
  assert.equal(calcEn?.rest, '12 * 34');

  const calcZh = matchScopePrefix('计算器 ', entries, []);
  assert.equal(calcZh?.kind, 'entry');
  assert.equal(calcZh?.candidate.item.id, 'calc');
  assert.equal(calcZh?.rest, '');

  // Pure action commands (screenshot, dictation) keep Enter-to-run and never open empty scope pills.
  assert.equal(matchScopePrefix('screenshot ', entries, []), null);
  assert.equal(matchScopePrefix('ss ', entries, []), null);
  assert.equal(matchScopePrefix('dictate ', entries, []), null);
  assert.equal(matchScopePrefix('mic ', entries, []), null);
});

test('Quicklink {query} scopes match preset aliases, explicit aliases, and localized triggers', () => {
  const entries = makeEntries();
  const inline = makeInlineScopes([
    {
      id: 'google',
      kind: 'link',
      name: 'Google',
      value: 'https://www.google.com/search?q={query}',
    },
    {
      id: 'github',
      kind: 'link',
      name: 'GitHub',
      value: 'https://github.com/search?q={query}',
      alias: 'gh',
    },
    {
      id: 'baidu',
      kind: 'link',
      name: 'Baidu',
      value: 'https://www.baidu.com/s?wd={query}',
      alias: 'bd',
    },
    {
      id: 'plain',
      kind: 'link',
      name: 'Docs',
      value: 'https://docs.example.com',
      alias: 'docs',
    },
  ]);

  const g = matchScopePrefix('g maka agent', entries, inline);
  assert.equal(g?.kind, 'inline');
  assert.equal(g?.candidate.item.title, 'Google');
  assert.equal(g?.rest, 'maka agent');

  const gh = matchScopePrefix('gh solidjs', entries, inline);
  assert.equal(gh?.kind, 'inline');
  assert.equal(gh?.candidate.item.title, 'GitHub');
  assert.equal(gh?.rest, 'solidjs');

  const bdZh = matchScopePrefix('百度 天气', entries, inline);
  assert.equal(bdZh?.kind, 'inline');
  assert.equal(bdZh?.candidate.item.title, 'Baidu');
  assert.equal(bdZh?.rest, '天气');

  // Non-template links and ordinary free-text queries must not enter any scope.
  assert.equal(matchScopePrefix('docs intro', entries, inline), null);
  assert.equal(matchScopePrefix('hello world', entries, inline), null);
  assert.equal(matchScopePrefix('bot', entries, inline), null);
  assert.equal(matchScopePrefix('   ', entries, inline), null);
});

test('priority order: custom plugin alias > explicit Quicklink alias > preset trigger > plugin keyword', () => {
  const inline = makeInlineScopes([
    {
      id: 'google',
      kind: 'link',
      name: 'Google',
      value: 'https://www.google.com/search?q={query}',
    },
    {
      id: 'gitlab',
      kind: 'link',
      name: 'GitLab',
      value: 'https://gitlab.com/search?search={query}',
      alias: 'g',
    },
    {
      id: 'fast-search',
      kind: 'link',
      name: 'FastSearch',
      value: 'https://fast.example.com/?q={query}',
      alias: 'f',
    },
  ]);

  // 1. User custom plugin alias beats both explicit Quicklink alias and preset trigger.
  const withPluginAlias = makeEntries({ appAlias: 'g', fileAlias: 'f' });
  const m1 = matchScopePrefix('g safari', withPluginAlias, inline);
  assert.equal(m1?.kind, 'entry');
  assert.equal(m1?.candidate.item.id, 'app');

  const m2 = matchScopePrefix('f report.pdf', withPluginAlias, inline);
  assert.equal(m2?.kind, 'entry');
  assert.equal(m2?.candidate.item.id, 'file');

  // 2. Without a custom plugin alias, explicit Quicklink alias beats preset default trigger and built-in plugin keyword.
  const withoutPluginAlias = makeEntries();
  const m3 = matchScopePrefix('g pipelines', withoutPluginAlias, inline);
  assert.equal(m3?.kind, 'inline');
  assert.equal(m3?.candidate.item.title, 'GitLab');

  const m4 = matchScopePrefix('f query', withoutPluginAlias, inline);
  assert.equal(m4?.kind, 'inline');
  assert.equal(m4?.candidate.item.title, 'FastSearch');

  // 3. Preset default trigger still matches on non-conflicting words.
  const m5 = matchScopePrefix('google news', withoutPluginAlias, inline);
  assert.equal(m5?.kind, 'inline');
  assert.equal(m5?.candidate.item.title, 'Google');

  // 4. Built-in plugin keyword matches when no alias or Quicklink trigger claims it.
  const m6 = matchScopePrefix('file notes.md', withoutPluginAlias, inline);
  assert.equal(m6?.kind, 'entry');
  assert.equal(m6?.candidate.item.id, 'file');
});
