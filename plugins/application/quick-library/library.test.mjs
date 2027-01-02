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
import { runInNewContext } from 'node:vm';
import { readFileSync } from 'node:fs';
import { transformSync } from 'esbuild';
import { runQuickLibraryStorageOp } from '../../shared/quick-notes-migration.ts';
import { afterKeyword } from '../../shared/quick-search.ts';
import {
  availableSearchPresets,
  compactLinkPreview,
  compactSnippetPreview,
  createPendingEditQueue,
  draftDefaultTrigger,
  draftProblem,
  expandSafeLink,
  expandSnippet,
  expandSnippetSync,
  hasSnippetPlaceholders,
  libraryItemActions,
  librarySearchTerms,
  linkDirectKeywords,
  linkFallbacks,
  linkIdFromScopeId,
  linkInlineScopes,
  linkScopeId,
  linkScopeTriggers,
  normalizeLinkAlias,
  normalizeTemplateUrl,
  parseLibrary,
  SEARCH_ENGINE_PRESETS,
  scopedLinkQuery,
  snippetPlaceholders,
  snippetPreview,
  upsertLibraryItem,
  websiteUrl,
} from './library.ts';

test('linkFallbacks exposes only valid link templates as row fallbacks and ignores blank queries', () => {
  const opened = [];
  const items = [
    { id: 'plain-link', kind: 'link', name: 'Maka', value: 'https://maka.example.com' },
    {
      id: 'snippet-with-placeholder',
      kind: 'snippet',
      name: 'Query Snippet',
      value: 'https://www.google.com/search?q={query}',
    },
    {
      id: 'tpl-google',
      kind: 'link',
      name: 'Google',
      value: 'https://www.google.com/search?q={query}',
    },
    {
      id: 'tpl-github',
      kind: 'link',
      name: 'GitHub',
      value: 'https://github.com/search?q={query}',
    },
  ];

  assert.deepEqual(
    linkFallbacks(items, '', (url) => opened.push(url)),
    [],
  );
  assert.deepEqual(
    linkFallbacks(items, '   \t\n  ', (url) => opened.push(url)),
    [],
  );

  const fallbacks = linkFallbacks(items, '  rust async  ', (url) => opened.push(url));
  assert.deepEqual(
    fallbacks.map(({ id, title, icon, detail, placement }) => ({
      id,
      title,
      icon,
      detail,
      placement,
    })),
    [
      {
        id: 'tpl-google',
        title: 'Google',
        icon: 'link',
        detail: 'google.com/search?q=rust%20async',
        placement: 'row',
      },
      {
        id: 'tpl-github',
        title: 'GitHub',
        icon: 'link',
        detail: 'github.com/search?q=rust%20async',
        placement: 'row',
      },
    ],
  );

  fallbacks[0].run('a&b=1/c#d 中文');
  fallbacks[1].run('   ');
  assert.deepEqual(opened, [
    'https://www.google.com/search?q=a%26b%3D1%2Fc%23d%20%E4%B8%AD%E6%96%87',
  ]);
});

test('security boundary rejects non-http(s) schemes, control chars, lone surrogates, and overlong URLs', () => {
  const malicious = [
    'javascript:alert({query})',
    'JAVASCRIPT:alert({query})',
    'data:text/html,<script>{query}</script>',
    'file:///etc/passwd?q={query}',
    'ftp://files.example.com/{query}',
    'mailto:user@example.com?subject={query}',
    'vbscript:msgbox({query})',
    'https://example.com/?q=\u0000{query}',
    'https://example.com/?q=\u0007{query}',
    'https://example.com/?q=\u001b{query}',
    'https://example.com/?q=\u007f{query}',
  ];

  for (const url of malicious) {
    assert.equal(websiteUrl(url), null, 'websiteUrl must reject ' + url);
    assert.equal(expandSafeLink(url, 'test'), null, 'expandSafeLink must reject ' + url);
  }

  // Lone UTF-16 surrogates and oversized pastes must return null rather than throwing URIError.
  assert.equal(expandSafeLink('https://example.com/search?q={query}', '\uD800'), null);
  assert.equal(expandSafeLink('https://example.com/search?q={query}', 'hi\uDFFF'), null);
  assert.equal(expandSafeLink('https://example.com/search?q={query}', 'a'.repeat(5000)), null);

  assert.equal(
    websiteUrl('localhost:3000/search?q={query}'),
    'https://localhost:3000/search?q={query}',
  );
  assert.equal(
    expandSafeLink('http://localhost:3000/search?q={query}', 'a b'),
    'http://localhost:3000/search?q=a%20b',
  );

  const opened = [];
  const items = [
    ...malicious.map((value, i) => ({
      id: 'bad-' + i,
      kind: 'link',
      name: 'Bad',
      value,
      alias: 'bad' + i,
    })),
    { id: 'ok', kind: 'link', name: 'Safe', value: 'https://example.com/search?q={query}' },
  ];
  const fallbacks = linkFallbacks(items, 'hello', (url) => opened.push(url));
  assert.deepEqual(
    fallbacks.map((fb) => fb.id),
    ['ok'],
  );

  // Malicious templates must never produce inline scopes either.
  assert.deepEqual(
    linkInlineScopes(items).map((scope) => scope.id),
    [linkScopeId('ok')],
  );

  fallbacks[0].run('x'.repeat(5000));
  assert.deepEqual(opened, []);
});

test('search engine presets deduplicate by normalized URL and immediately become fallbacks when added', () => {
  assert.deepEqual(
    SEARCH_ENGINE_PRESETS.map((preset) => preset.name),
    ['Google', 'Bing', 'Baidu', 'GitHub', 'YouTube', 'Wikipedia', 'DuckDuckGo'],
  );

  assert.equal(
    normalizeTemplateUrl('http://WWW.GOOGLE.COM/search/?q={query}'),
    normalizeTemplateUrl('https://google.com/search?q={query}'),
  );
  assert.equal(
    normalizeTemplateUrl('https://duckduckgo.com?q={query}'),
    normalizeTemplateUrl('https://duckduckgo.com/?q={query}'),
  );
  assert.equal(
    normalizeTemplateUrl('http://baidu.com/s/?wd={query}'),
    normalizeTemplateUrl('https://www.baidu.com/s?wd={query}'),
  );

  const library = [
    { id: 'home-google', kind: 'link', name: 'Google Home', value: 'https://www.google.com/' },
    {
      id: 'snippet-gh',
      kind: 'snippet',
      name: 'GitHub snippet',
      value: 'https://github.com/search?q={query}',
    },
    {
      id: 'renamed-google',
      kind: 'link',
      name: 'G',
      value: 'http://google.com/search?q={query}',
    },
    {
      id: 'custom-baidu',
      kind: 'link',
      name: '百度',
      value: 'http://baidu.com/s?wd={query}',
    },
  ];

  assert.deepEqual(
    availableSearchPresets(library).map((preset) => preset.name),
    ['Bing', 'GitHub', 'YouTube', 'Wikipedia', 'DuckDuckGo'],
  );

  const added = [
    ...library,
    ...availableSearchPresets(library).map((preset, i) => ({
      id: 'preset-' + i,
      kind: 'link',
      name: preset.name,
      value: preset.url,
    })),
  ];

  assert.deepEqual(availableSearchPresets(added), []);

  const opened = [];
  const fallbacks = linkFallbacks(added, 'maka', (url) => opened.push(url));
  assert.deepEqual(
    fallbacks.map((fb) => fb.title),
    ['G', '百度', 'Bing', 'GitHub', 'YouTube', 'Wikipedia', 'DuckDuckGo'],
  );

  fallbacks[3].run('quick-library');
  assert.deepEqual(opened, ['https://github.com/search?q=quick-library']);

  const afterDelete = added.filter((item) => item.name !== 'Wikipedia');
  assert.deepEqual(
    availableSearchPresets(afterDelete).map((preset) => preset.name),
    ['Wikipedia'],
  );
});

test('Quick Links preserves the full term when a multi-word name expands in lowercase', () => {
  const item = { kind: 'link', name: 'İstanbul Arama', value: 'https://example.com/?q={query}' };
  const keywords = linkDirectKeywords(item);
  for (const prefix of ['İstanbul Arama', 'i\u0307stanbul arama']) {
    for (const term of ['rust async', '中文', '猫', '📚']) {
      const query = prefix + ' ' + term;
      assert.equal(afterKeyword(query, keywords), term);
      assert.deepEqual(
        linkFallbacks([item], query, () => {}),
        [],
      );
    }
  }
  assert.equal(afterKeyword(item.name, keywords), '');
  assert.equal(afterKeyword(item.name + 'x rust', keywords), null);
});

test('linkDirectKeywords and linkFallbacks respect explicit aliases without hijacking item names', () => {
  const items = [
    {
      id: 'tpl-google',
      kind: 'link',
      name: 'Google',
      value: 'https://www.google.com/search?q={query}',
    },
    {
      id: 'tpl-go',
      kind: 'link',
      name: 'Go',
      value: 'https://pkg.go.dev/search?q={query}',
      alias: 'gopkg',
    },
    {
      id: 'tpl-so',
      kind: 'link',
      name: 'Stack Overflow',
      value: 'https://stackoverflow.com/search?q={query}',
    },
  ];

  // Explicit alias replaces item.name in direct keyword matching; un-aliased links keep name/triggers.
  assert.deepEqual(linkDirectKeywords(items[0]), ['g', 'google']);
  assert.deepEqual(linkDirectKeywords(items[1]), ['gopkg']);
  assert.deepEqual(linkDirectKeywords(items[2]), ['Stack Overflow']);

  // Typing "go to settings" does NOT suppress Go in fallbacks or hijack via item.name.
  assert.deepEqual(
    linkFallbacks(items, 'go to settings', () => {}).map((fb) => fb.id),
    ['tpl-google', 'tpl-go', 'tpl-so'],
  );
  // Typing the explicit alias "gopkg fmt" DOES match Go directly (and suppresses Go fallback).
  assert.deepEqual(
    linkFallbacks(items, 'gopkg fmt', () => {}).map((fb) => fb.id),
    ['tpl-google', 'tpl-so'],
  );
  // Multi-word un-aliased link still matches by full name.
  assert.deepEqual(
    linkFallbacks(items, 'Stack Overflow signals', () => {}).map((fb) => fb.id),
    ['tpl-google', 'tpl-go'],
  );
  assert.deepEqual(
    linkFallbacks(items, 'g rust', () => {}).map((fb) => fb.id),
    ['tpl-go', 'tpl-so'],
  );
  assert.deepEqual(
    linkFallbacks(items, 'link Google rust', () => {}, ['link', 'links']).map((fb) => fb.id),
    ['tpl-go', 'tpl-so'],
  );
});

test('draftDefaultTrigger reflects actual effective triggers and draftProblem validates aliases', () => {
  assert.equal(
    draftDefaultTrigger({
      id: null,
      kind: 'link',
      name: 'Google',
      value: 'https://www.google.com/search?q={query}',
    }),
    'g',
  );
  assert.equal(
    draftDefaultTrigger({
      id: null,
      kind: 'link',
      name: 'MDN',
      value: 'https://developer.mozilla.org/en-US/search?q={query}',
    }),
    'mdn',
  );
  // Multi-word custom search engine and empty draft have no default trigger (blank placeholder).
  assert.equal(
    draftDefaultTrigger({
      id: null,
      kind: 'link',
      name: 'Stack Overflow',
      value: 'https://stackoverflow.com/search?q={query}',
    }),
    undefined,
  );
  assert.equal(
    draftDefaultTrigger({ id: null, kind: 'link', name: '', value: '', searchEngine: true }),
    undefined,
  );

  const existing = [
    {
      id: 'go-1',
      kind: 'link',
      name: 'Go',
      value: 'https://pkg.go.dev/search?q={query}',
      alias: 'gopkg',
    },
  ];

  // Duplicate explicit alias on a different link is rejected.
  assert.deepEqual(
    draftProblem(
      {
        id: 'other-2',
        kind: 'link',
        name: 'Go Docs',
        value: 'https://go.dev/search?q={query}',
        alias: 'GOPKG',
      },
      existing,
    ),
    { key: 'Used by {title}', values: { title: 'Go' } },
  );
  // Editing the same link with its own alias is allowed.
  assert.equal(
    draftProblem(
      {
        id: 'go-1',
        kind: 'link',
        name: 'Go',
        value: 'https://pkg.go.dev/search?q={query}',
        alias: 'gopkg',
      },
      existing,
    ),
    null,
  );
  // Spaces and overlong aliases are rejected.
  assert.deepEqual(
    draftProblem(
      {
        id: null,
        kind: 'link',
        name: 'Docs',
        value: 'https://docs.example.com/?q={query}',
        alias: 'my alias',
      },
      existing,
    ),
    { key: 'Alias cannot contain spaces' },
  );
  assert.deepEqual(
    draftProblem(
      {
        id: null,
        kind: 'link',
        name: 'Docs',
        value: 'https://docs.example.com/?q={query}',
        alias: 'a'.repeat(33),
      },
      existing,
    ),
    { key: 'The alias is too long' },
  );
});

test('linkInlineScopes resolves preset defaults, explicit alias overrides, localized triggers, and scoped queries', () => {
  const items = [
    { id: 'plain', kind: 'link', name: 'Maka', value: 'https://maka.example.com' },
    {
      id: 'preset-google',
      kind: 'link',
      name: 'Google',
      value: 'https://www.google.com/search?q={query}',
    },
    {
      id: 'preset-baidu',
      kind: 'link',
      name: 'Baidu',
      value: 'https://www.baidu.com/s?wd={query}',
    },
    {
      id: 'custom-google',
      kind: 'link',
      name: 'Google',
      value: 'https://www.google.com/search?q={query}',
      alias: 'gg',
    },
    {
      id: 'go-with-alias',
      kind: 'link',
      name: 'Go',
      value: 'https://pkg.go.dev/search?q={query}',
      alias: 'gopkg',
    },
    {
      id: 'multi-word-with-alias',
      kind: 'link',
      name: 'Stack Overflow',
      value: 'https://stackoverflow.com/search?q={query}',
      alias: 'so',
    },
    {
      id: 'multi-word-no-alias',
      kind: 'link',
      name: 'Hacker News',
      value: 'https://hn.algolia.com/?q={query}',
    },
  ];

  const scopes = linkInlineScopes(items);
  assert.equal(scopes.length, 6);
  assert.equal(linkIdFromScopeId(scopes[0].id), 'preset-google');
  assert.equal(linkIdFromScopeId('links'), null);

  // Explicit alias emits { alias } cleanly without duplicating triggers.
  assert.deepEqual(scopes[2], {
    id: linkScopeId('custom-google'),
    title: 'Google',
    icon: 'link',
    alias: 'gg',
  });

  assert.deepEqual(linkScopeTriggers(items[1]), {
    alias: undefined,
    triggers: ['g', 'google'],
  });
  assert.deepEqual(linkScopeTriggers(items[2]), {
    alias: undefined,
    triggers: ['bd', 'baidu', '百度'],
  });
  assert.deepEqual(linkScopeTriggers(items[3]), {
    alias: 'gg',
    triggers: ['gg'],
  });
  assert.deepEqual(linkScopeTriggers(items[4]), {
    alias: 'gopkg',
    triggers: ['gopkg'],
  });
  assert.deepEqual(linkScopeTriggers(items[5]), {
    alias: 'so',
    triggers: ['so'],
  });
  assert.deepEqual(linkScopeTriggers(items[6]), {
    alias: undefined,
    triggers: [],
  });

  assert.equal(scopedLinkQuery(items[1], 'g rust async'), 'rust async');
  assert.equal(scopedLinkQuery(items[1], 'g '), '');
  assert.equal(scopedLinkQuery(items[2], '百度 今天天气'), '今天天气');
  assert.equal(scopedLinkQuery(items[6], 'show hn'), 'show hn');

  assert.ok(librarySearchTerms(items[2]).includes('bd'));
  assert.ok(librarySearchTerms(items[2]).includes('百度'));
  assert.ok(librarySearchTerms(items[4]).includes('Go'));
  assert.ok(librarySearchTerms(items[4]).includes('gopkg'));
});

test('parseLibrary preserves optional aliases and keeps legacy records backward-compatible', () => {
  const stored = JSON.stringify([
    { id: '1', kind: 'link', name: 'Google', value: 'https://www.google.com/search?q={query}' },
    {
      id: '2',
      kind: 'link',
      name: 'GitHub',
      value: 'https://github.com/search?q={query}',
      alias: '  GH  ',
    },
    {
      id: '3',
      kind: 'snippet',
      name: 'Greeting',
      value: 'Hello',
      alias: '   ',
    },
  ]);

  assert.deepEqual(parseLibrary(stored), [
    { id: '1', kind: 'link', name: 'Google', value: 'https://www.google.com/search?q={query}' },
    {
      id: '2',
      kind: 'link',
      name: 'GitHub',
      value: 'https://github.com/search?q={query}',
      alias: 'gh',
    },
    { id: '3', kind: 'snippet', name: 'Greeting', value: 'Hello' },
  ]);
  assert.equal(normalizeLinkAlias('  My Alias  '), 'myalias');
  assert.equal(normalizeLinkAlias('   '), undefined);
});

test('compactLinkPreview truncates long URL previews to 120 chars without truncating opened URLs', () => {
  const longQuery = 'rust-async-'.repeat(20);
  const template = 'https://www.google.com/search?q={query}';
  const expanded = expandSafeLink(template, longQuery);
  assert.ok(expanded !== null && expanded.length > 200);

  const preview = compactLinkPreview(expanded);
  assert.equal(preview.length, 120);
  assert.ok(preview.startsWith('google.com/search?q='));

  const opened = [];
  const fallbacks = linkFallbacks(
    [{ id: 'tpl-google', kind: 'link', name: 'Google', value: template }],
    longQuery,
    (url) => opened.push(url),
  );
  assert.equal(fallbacks.length, 1);
  assert.equal(fallbacks[0].detail, preview);
  assert.equal(fallbacks[0].detail?.length, 120);

  fallbacks[0].run(longQuery);
  assert.deepEqual(opened, [expanded]);
});

test('expandSnippet performs strict single-pass expansion and blocks clipboard placeholder injection', async () => {
  const fixed = new Date(2026, 3, 5, 9, 7, 3, 123);
  const hostileClipboard = 'Copied {date} {time} {datetime} {iso_date} {clipboard} $& $1 $$';
  let clipboardReads = 0;

  const result = await expandSnippet('[{date} {time}] {clipboard} -> {clipboard} ({iso_date})', {
    now: fixed,
    clipboard: async () => {
      clipboardReads += 1;
      return hostileClipboard;
    },
  });

  assert.equal(clipboardReads, 1);
  assert.equal(
    result,
    `[2026-04-05 09:07] ${hostileClipboard} -> ${hostileClipboard} (${fixed.toISOString()})`,
  );
});

test('expandSnippet preserves unknown placeholders and code braces untouched', async () => {
  const fixed = new Date(2026, 11, 24, 18, 30, 0);
  const template =
    'const obj = { foo: "{foo}", upper: "{DATE}", query: "{query}", unclosed: "{clipboard", nested: "{{date}}" };';

  assert.deepEqual(snippetPlaceholders(template), ['{date}']);
  assert.equal(hasSnippetPlaceholders(template), true);
  assert.equal(hasSnippetPlaceholders('const obj = { foo: "{bar}" };'), false);

  let clipboardTouched = false;
  const expanded = await expandSnippet(template, {
    now: fixed,
    clipboard: async () => {
      clipboardTouched = true;
      return 'should-not-read';
    },
  });

  assert.equal(clipboardTouched, false);
  assert.equal(
    expanded,
    'const obj = { foo: "{foo}", upper: "{DATE}", query: "{query}", unclosed: "{clipboard", nested: "{2026-12-24}" };',
  );
});

test('expandSnippet expands empty clipboard and propagates clipboard read failures', async () => {
  const fixed = new Date(2026, 0, 2, 3, 4, 5);

  assert.equal(
    await expandSnippet('Link: [{clipboard}] on {date}', {
      now: fixed,
      clipboard: async () => '',
    }),
    'Link: [] on 2026-01-02',
  );

  assert.equal(
    await expandSnippet('Link: [{clipboard}]', {
      now: fixed,
    }),
    'Link: []',
  );

  await assert.rejects(
    () =>
      expandSnippet('Link: [{clipboard}] on {date}', {
        now: fixed,
        clipboard: async () => {
          throw new Error('clipboard permission denied');
        },
      }),
    /clipboard permission denied/,
  );

  await assert.rejects(
    () =>
      expandSnippet('Link: [{clipboard}]', {
        now: fixed,
        clipboard: () => {
          throw new Error('sync failure');
        },
      }),
    /sync failure/,
  );
});

test('expandSnippet formats deterministic clock placeholders from a single clock snapshot', async () => {
  const fixedUtc = new Date('2026-06-15T14:05:09.123Z');
  const expectedDate = `${String(fixedUtc.getFullYear()).padStart(4, '0')}-${String(
    fixedUtc.getMonth() + 1,
  ).padStart(2, '0')}-${String(fixedUtc.getDate()).padStart(2, '0')}`;
  const expectedTime = `${String(fixedUtc.getHours()).padStart(2, '0')}:${String(
    fixedUtc.getMinutes(),
  ).padStart(2, '0')}`;

  let clockReads = 0;
  const expanded = await expandSnippet('{date} | {time} | {datetime} | {iso_date}', {
    now: () => {
      clockReads += 1;
      return fixedUtc;
    },
  });

  assert.equal(clockReads, 1);
  assert.equal(
    expanded,
    `${expectedDate} | ${expectedTime} | ${expectedDate} ${expectedTime} | 2026-06-15T14:05:09.123Z`,
  );

  // Plain text without placeholders should not read clock or clipboard.
  let plainClockReads = 0;
  assert.equal(
    expandSnippetSync('Plain text snippet', {
      now: () => {
        plainClockReads += 1;
        return fixedUtc;
      },
    }),
    'Plain text snippet',
  );
  assert.equal(plainClockReads, 0);
});

test('snippetPreview surfaces live preview for clock placeholders and omits preview when clipboard is needed', () => {
  const fixed = new Date(2026, 7, 9, 8, 5, 0);
  const labels = { preview: 'Preview', placeholders: 'Placeholders' };

  assert.deepEqual(snippetPreview('Simple sign-off', labels, fixed), {
    text: 'Simple sign-off',
    fields: [],
  });

  assert.deepEqual(snippetPreview('Standup {date}\nAt {time}', labels, fixed), {
    text: 'Standup {date}\nAt {time}',
    fields: [
      { label: 'Preview', value: 'Standup 2026-08-09 At 08:05' },
      { label: 'Placeholders', value: '{date}, {time}' },
    ],
  });

  assert.deepEqual(snippetPreview('Review {clipboard} ({date})', labels, fixed), {
    text: 'Review {clipboard} ({date})',
    fields: [{ label: 'Placeholders', value: '{clipboard}, {date}' }],
  });

  assert.equal(compactSnippetPreview('a\n\t  b   c'), 'a b c');
});

test('libraryItemActions builds contextual ActionPanel menus for snippets and links', () => {
  const labels = {
    copyUrl: 'Copy URL',
    copyRawTemplate: 'Copy raw template',
    edit: 'Edit',
    remove: 'Delete',
    confirmDelete: 'Delete item?',
  };
  const log = [];
  const handlers = {
    copyUrl: (url) => log.push(['copyUrl', url]),
    copyRaw: (raw) => log.push(['copyRaw', raw]),
    onEdit: (item) => log.push(['edit', item.id]),
    onDelete: (item) => log.push(['delete', item.id]),
  };

  // 1. Dynamic snippet: includes Copy raw template + Edit (new group) + Delete (confirmed).
  const dynamicSnippet = {
    id: 'snip-dyn',
    kind: 'snippet',
    name: 'Daily Note',
    value: '[{date}] {clipboard}',
  };
  const dynActions = libraryItemActions(dynamicSnippet, { labels, handlers });
  assert.deepEqual(
    dynActions.map((a) => ({
      title: a.title,
      icon: a.icon,
      startsGroup: Boolean(a.startsGroup),
      confirm: a.confirm,
    })),
    [
      { title: 'Copy raw template', icon: 'copy', startsGroup: false, confirm: undefined },
      { title: 'Edit', icon: 'edit', startsGroup: true, confirm: undefined },
      { title: 'Delete', icon: 'trash', startsGroup: false, confirm: 'Delete item?' },
    ],
  );
  dynActions[0].run();
  dynActions[1].run();
  dynActions[2].run();

  // 2. Plain snippet: omits redundant Copy raw template.
  const plainSnippet = {
    id: 'snip-plain',
    kind: 'snippet',
    name: 'Greeting',
    value: 'Hello there',
  };
  const plainActions = libraryItemActions(plainSnippet, { labels, handlers });
  assert.deepEqual(
    plainActions.map((a) => a.title),
    ['Edit', 'Delete'],
  );
  assert.equal(plainActions[0].startsGroup, true);

  // 3. Regular link: Copy URL copies raw link value.
  const plainLink = {
    id: 'link-docs',
    kind: 'link',
    name: 'Docs',
    value: 'https://example.com/docs',
  };
  const linkActions = libraryItemActions(plainLink, { labels, handlers });
  assert.deepEqual(
    linkActions.map((a) => a.title),
    ['Copy URL', 'Edit', 'Delete'],
  );
  linkActions[0].run();

  // 4. Expanded search link: Copy URL copies expanded URL rather than raw template.
  const searchLink = {
    id: 'link-gh',
    kind: 'link',
    name: 'GitHub',
    value: 'https://github.com/search?q={query}',
  };
  const expandedActions = libraryItemActions(searchLink, {
    expandedUrl: 'https://github.com/search?q=maka',
    labels,
    handlers,
  });
  expandedActions[0].run();

  assert.deepEqual(log, [
    ['copyRaw', '[{date}] {clipboard}'],
    ['edit', 'snip-dyn'],
    ['delete', 'snip-dyn'],
    ['copyUrl', 'https://example.com/docs'],
    ['copyUrl', 'https://github.com/search?q=maka'],
  ]);
});

test('createPendingEditQueue enforces one-shot, kind-scoped handoff and token-guarded cleanup', () => {
  const queue = createPendingEditQueue();

  assert.equal(queue.take('snippet'), null);
  const clearFirst = queue.request('snip-1', 'snippet');

  // Different settings kind must not consume a Snippet edit request.
  assert.equal(queue.take('link'), null);

  // Target settings kind consumes the request once; subsequent reads return null.
  assert.equal(queue.take('snippet'), 'snip-1');
  assert.equal(queue.take('snippet'), null);
  clearFirst();

  // Stale clear from a superseded request must not cancel a newer request.
  const clearStale = queue.request('link-1', 'link');
  const clearCurrent = queue.request('snip-1', 'snippet');
  clearStale();
  assert.equal(queue.take('snippet'), 'snip-1');

  // Unconsumed request is cleared when openSettings() fails or no-ops.
  const clearUnmounted = queue.request('link-1', 'link');
  clearUnmounted();
  assert.equal(queue.take('link'), null);
  clearCurrent();
});

test('upsertLibraryItem updates existing items in place and preserves drafts deleted from another surface', () => {
  const first = { id: 'snip-1', kind: 'snippet', name: 'Standup', value: '[{date}] Update' };
  const second = { id: 'snip-2', kind: 'snippet', name: 'Sign-off', value: 'Thanks' };

  assert.deepEqual(
    upsertLibraryItem([first, second], { ...first, value: '[{date}] Daily Update' }),
    [{ ...first, value: '[{date}] Daily Update' }, second],
  );

  // If snip-1 was deleted via Cmd+K while edited in Settings, saving re-inserts the edited draft instead of dropping it.
  const editedAfterDelete = { ...first, name: 'Standup v2', value: '[{date}] Recovered' };
  assert.deepEqual(upsertLibraryItem([second], editedAfterDelete), [second, editedAfterDelete]);
});
test('multiline snippet content passes validation, saves verbatim, and previews cleanly', () => {
  const draft = {
    id: null,
    kind: 'snippet',
    name: 'Review checklist',
    value: 'Line 1: check invariants\nLine 2: run tests',
    alias: '',
  };
  assert.equal(draftProblem(draft, []), null);
  const saved = upsertLibraryItem([], {
    id: 'snip-multiline',
    kind: 'snippet',
    name: draft.name,
    value: draft.value,
  });
  assert.equal(saved[0].value, 'Line 1: check invariants\nLine 2: run tests');
  assert.equal(compactSnippetPreview(saved[0].value), 'Line 1: check invariants Line 2: run tests');
});

async function libraryStore(code, links) {
  const original = { id: 'a', kind: 'snippet', name: 'A', value: 'old' };
  const note = { id: 'n', kind: 'note', name: 'N', value: 'keep' };
  let stored = JSON.stringify([...(links ?? [original]), note]);
  const error = Object.assign(new Error('write failed'), { code });
  let first = true;
  const Storage = {
    getItem: async () => stored,
    async setItem(_, value) {
      if (first) {
        first = false;
        if (code !== 'ERR_NSH_QUOTA_EXCEEDED') stored = value;
        throw error;
      }
      stored = value;
    },
  };
  const signal = (value) =>
    Object.assign(() => value, {
      set: (next) => {
        value = next;
      },
    });
  const module = { exports: {} };
  const ui = readFileSync(new URL('./ui.tsx', import.meta.url), 'utf8');
  runInNewContext(transformSync(ui, { loader: 'tsx', format: 'cjs' }).code, {
    module,
    React: { createElement: (_, props) => props },
    require: () => ({
      Storage,
      signal,
      quickToolView: {},
      draftProblem,
      tr: (key, values) => key.replace('{title}', values.title),
      parseLibrary,
      createPendingEditQueue,
      runQuickLibraryStorageOp,
    }),
  });
  const { library } = module.exports.activate().exports.snippetsSettings.render({});
  const idle = () => runQuickLibraryStorageOp(async () => {});
  await idle();
  return { library, original, note, idle, error, read: () => JSON.parse(stored) };
}

test('quota refusal restores the library, reports the failure and clears it after a successful save', async () => {
  const { library, original, note, idle, error, read } =
    await libraryStore('ERR_NSH_QUOTA_EXCEEDED');
  const reports = [];
  library.save([...library.items(), { ...original, id: 'b' }], (reason, rolledBack) =>
    reports.push({ reason, rolledBack }),
  );
  await idle();
  assert.equal(library.failure(), error);
  assert.equal(library.items().length, 1);
  assert.deepEqual(reports, [{ reason: error, rolledBack: true }]);
  library.save(library.items().filter((item) => item.id !== 'a'));
  await idle();
  assert.deepEqual(read(), [note]);
  assert.equal(library.failure(), null);
});

for (const code of ['ERR_NSH_QUOTA_EXCEEDED', 'EIO']) {
  test(`queued saves keep later changes and respect storage state after ${code}`, async () => {
    const { library, original, note, idle, read } = await libraryStore(code);
    const edited = { ...original, value: 'new' };
    const added = { ...original, id: 'b' };
    library.save([edited]);
    library.save([...library.items(), added]);
    await idle();
    const expected = [code === 'EIO' ? edited : original, added];
    assert.deepEqual(read(), [...expected, note]);
    assert.deepEqual([...library.items()], expected);
    assert.equal(library.failure(), null);
  });
}

test('a queued delete does not retry a refused addition or discard a newer edit', async () => {
  const { library, original, note, idle, read } = await libraryStore('ERR_NSH_QUOTA_EXCEEDED');
  const reports = [];
  library.save([...library.items(), { ...original, id: 'b' }], (_, rolledBack) =>
    reports.push(rolledBack),
  );
  const newer = { ...original, id: 'c' };
  library.save([...library.items(), newer]);
  library.save(library.items().filter((item) => item.id !== 'a'));
  await idle();
  assert.deepEqual(read(), [newer, note]);
  assert.deepEqual([...library.items()], [newer]);
  assert.deepEqual(reports, [false]);
});

test('a refused alias change cannot release the alias for a queued link edit', async () => {
  const a = { id: 'a', kind: 'link', name: 'A', alias: 'aa', value: 'https://a.test/?q={query}' };
  const b = { ...a, id: 'b', name: 'B', alias: 'bb' };
  const { library, note, idle, read } = await libraryStore('ERR_NSH_QUOTA_EXCEEDED', [a, b]);
  const reports = [];
  library.save(upsertLibraryItem(library.items(), { ...a, alias: 'zz', name: 'N'.repeat(150) }));
  const edit = { ...b, alias: 'aa' };
  assert.equal(draftProblem(edit, library.items()), null);
  library.save(upsertLibraryItem(library.items(), edit), (error, rolledBack) =>
    reports.push([error.message, rolledBack]),
  );
  await idle();
  assert.deepEqual(read(), [a, b, note]);
  assert.deepEqual([...library.items()], [a, b]);
  assert.deepEqual(reports, [['Used by A', true]]);
  library.save(upsertLibraryItem(library.items(), { ...b, alias: 'cc' }));
  await idle();
  assert.deepEqual(read(), [a, { ...b, alias: 'cc' }, note]);
  assert.equal(library.failure(), null);
});
