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
import { inlineScopeKeywords, isEntryScopeable, matchScopePrefix } from '../app/quick-scope.ts';
import {
  linkInlineScopes,
  SEARCH_ENGINE_PRESETS,
} from '../../../../plugins/application/quick-library/library.ts';

function makeEntries(overrides = {}) {
  return [
    {
      key: 'quick-chat-ui/tool/baka',
      alias: overrides.bakaAlias,
      keywords: ['baka', 'Maka Baka', '助手'],
      scopeable: isEntryScopeable({ run: () => {}, scopeable: true }),
      item: { id: 'baka' },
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

test('inlineScopeKeywords and matchScopePrefix enforce that explicit alias replaces triggers', () => {
  // Plugin supplying { alias: 'j' } with omitted or empty triggers works directly.
  assert.deepEqual(inlineScopeKeywords({ alias: 'j' }), ['j']);
  assert.deepEqual(inlineScopeKeywords({ alias: 'j', triggers: [] }), ['j']);
  // Plugin supplying both alias and default triggers uses alias as sole active keyword.
  assert.deepEqual(inlineScopeKeywords({ alias: 'gg', triggers: ['g', 'google'] }), ['gg']);
  assert.deepEqual(inlineScopeKeywords({ triggers: ['g', 'google'] }), ['g', 'google']);
  assert.deepEqual(inlineScopeKeywords({}), []);

  const entries = makeEntries();
  const inline = [
    { key: 'jira/search', alias: 'j', item: { id: 'jira' } },
    { key: 'google/search', alias: 'gg', triggers: ['g', 'google'], item: { id: 'google' } },
  ];

  const byAliasOnly = matchScopePrefix('j PROJ-42', entries, inline);
  assert.equal(byAliasOnly?.kind, 'inline');
  assert.equal(byAliasOnly?.candidate.item.id, 'jira');
  assert.equal(byAliasOnly?.rest, 'PROJ-42');

  const byOverridingAlias = matchScopePrefix('gg rust', entries, inline);
  assert.equal(byOverridingAlias?.kind, 'inline');
  assert.equal(byOverridingAlias?.candidate.item.id, 'google');

  // Replaced default triggers must NOT fall through to byInlineTrigger when alias is set.
  assert.equal(matchScopePrefix('g rust', entries, inline), null);
  assert.equal(matchScopePrefix('google rust', entries, inline), null);
});

test('baka and calc enter scope pills while pure action commands do not', () => {
  const entries = makeEntries({ screenshotAlias: 'ss', dictationAlias: 'mic' });

  const bakaEn = matchScopePrefix('baka summarize today', entries, []);
  assert.equal(bakaEn?.kind, 'entry');
  assert.equal(bakaEn?.candidate.item.id, 'baka');
  assert.equal(bakaEn?.rest, 'summarize today');

  const bakaZh = matchScopePrefix('助手 帮我看看', entries, []);
  assert.equal(bakaZh?.kind, 'entry');
  assert.equal(bakaZh?.candidate.item.id, 'baka');
  assert.equal(bakaZh?.rest, '帮我看看');

  const bakaEmpty = matchScopePrefix('baka ', entries, []);
  assert.equal(bakaEmpty?.kind, 'entry');
  assert.equal(bakaEmpty?.candidate.item.id, 'baka');
  assert.equal(bakaEmpty?.rest, '');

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

test('Quicklink {query} scopes match added presets, explicit aliases, and localized triggers', () => {
  const entries = makeEntries();
  const presetItems = SEARCH_ENGINE_PRESETS.map((preset, index) => ({
    id: `preset-${index}`,
    kind: 'link',
    name: preset.name,
    value: preset.url,
  }));
  const inline = makeInlineScopes([
    ...presetItems,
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

  const bing = matchScopePrefix('bing rust', entries, inline);
  assert.equal(bing?.kind, 'inline');
  assert.equal(bing?.candidate.item.title, 'Bing');

  const yt = matchScopePrefix('yt ambient', entries, inline);
  assert.equal(yt?.kind, 'inline');
  assert.equal(yt?.candidate.item.title, 'YouTube');

  // Non-template links and ordinary free-text queries must not enter any scope.
  assert.equal(matchScopePrefix('docs intro', entries, inline), null);
  assert.equal(matchScopePrefix('hello world', entries, inline), null);
  assert.equal(matchScopePrefix('baka', entries, inline), null);
  assert.equal(matchScopePrefix('   ', entries, inline), null);
});

test('priority order: custom plugin alias > explicit Quicklink alias > plugin keyword > default trigger', () => {
  // Preset Google appears FIRST in the list, before explicit GitLab alias 'g'.
  const inline = makeInlineScopes([
    {
      id: 'google-preset',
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
    {
      id: 'unaliased-baka-link',
      kind: 'link',
      name: 'Baka',
      value: 'https://baka.example.com/?q={query}',
    },
    {
      id: 'unaliased-file-link',
      kind: 'link',
      name: '文件',
      value: 'https://files.example.com/?q={query}',
    },
    {
      id: 'go-docs',
      kind: 'link',
      name: 'Go',
      value: 'https://pkg.go.dev/search?q={query}',
      alias: 'gopkg',
    },
  ]);

  // 1. User custom plugin alias beats both explicit Quicklink alias and preset default trigger.
  const withPluginAlias = makeEntries({ appAlias: 'g', fileAlias: 'f' });
  const m1 = matchScopePrefix('g safari', withPluginAlias, inline);
  assert.equal(m1?.kind, 'entry');
  assert.equal(m1?.candidate.item.id, 'app');

  const m2 = matchScopePrefix('f report.pdf', withPluginAlias, inline);
  assert.equal(m2?.kind, 'entry');
  assert.equal(m2?.candidate.item.id, 'file');

  // 2. Explicit Quicklink alias beats preset default trigger (even when preset is listed first) and built-in plugin keywords.
  const withoutPluginAlias = makeEntries();
  const m3 = matchScopePrefix('g pipelines', withoutPluginAlias, inline);
  assert.equal(m3?.kind, 'inline');
  assert.equal(m3?.candidate.item.title, 'GitLab');

  const m4 = matchScopePrefix('f query', withoutPluginAlias, inline);
  assert.equal(m4?.kind, 'inline');
  assert.equal(m4?.candidate.item.title, 'FastSearch');

  // 3. Built-in plugin keywords beat un-aliased single-word Quicklink names (no accidental command hijack).
  const mBaka = matchScopePrefix('baka summarize', withoutPluginAlias, inline);
  assert.equal(mBaka?.kind, 'entry');
  assert.equal(mBaka?.candidate.item.id, 'baka');

  const mFileZh = matchScopePrefix('文件 notes.md', withoutPluginAlias, inline);
  assert.equal(mFileZh?.kind, 'entry');
  assert.equal(mFileZh?.candidate.item.id, 'file');

  // 4. Explicit alias replaces single-word name so common words like 'go to settings' are never hijacked.
  assert.equal(matchScopePrefix('go to settings', withoutPluginAlias, inline), null);
  const mGo = matchScopePrefix('gopkg fmt', withoutPluginAlias, inline);
  assert.equal(mGo?.kind, 'inline');
  assert.equal(mGo?.candidate.item.title, 'Go');

  // 5. Preset default triggers still work on non-conflicting words.
  const mGoogle = matchScopePrefix('google news', withoutPluginAlias, inline);
  assert.equal(mGoogle?.kind, 'inline');
  assert.equal(mGoogle?.candidate.item.title, 'Google');

  // 6. Setting explicit alias on a preset replaces its single-letter default trigger so it can be disabled.
  const googleNoShortG = makeInlineScopes([
    {
      id: 'google-preset',
      kind: 'link',
      name: 'Google',
      value: 'https://www.google.com/search?q={query}',
      alias: 'google',
    },
  ]);
  assert.equal(matchScopePrefix('g news', withoutPluginAlias, googleNoShortG), null);
  const mGoogleExplicit = matchScopePrefix('google news', withoutPluginAlias, googleNoShortG);
  assert.equal(mGoogleExplicit?.kind, 'inline');
  assert.equal(mGoogleExplicit?.candidate.item.title, 'Google');
});
