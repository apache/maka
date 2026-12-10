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
import {
  availableSearchPresets,
  compactLinkPreview,
  expandSafeLink,
  linkFallbacks,
  normalizeTemplateUrl,
  SEARCH_ENGINE_PRESETS,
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

test('security boundary rejects non-http(s) schemes and overlong expanded URLs while allowing host:port', () => {
  const malicious = [
    'javascript:alert({query})',
    'JAVASCRIPT:alert({query})',
    'data:text/html,<script>{query}</script>',
    'file:///etc/passwd?q={query}',
    'ftp://files.example.com/{query}',
    'mailto:user@example.com?subject={query}',
    'vbscript:msgbox({query})',
  ];

  for (const url of malicious) {
    assert.equal(websiteUrl(url), null, 'websiteUrl must reject ' + url);
    assert.equal(expandSafeLink(url, 'test'), null, 'expandSafeLink must reject ' + url);
  }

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
    ...malicious.map((value, i) => ({ id: 'bad-' + i, kind: 'link', name: 'Bad', value })),
    { id: 'ok', kind: 'link', name: 'Safe', value: 'https://example.com/search?q={query}' },
  ];
  const fallbacks = linkFallbacks(items, 'hello', (url) => opened.push(url));
  assert.deepEqual(
    fallbacks.map((fb) => fb.id),
    ['ok'],
  );

  fallbacks[0].run('x'.repeat(5000));
  assert.deepEqual(opened, []);
});

test('search engine presets deduplicate by normalized URL and immediately become fallbacks when added', () => {
  assert.deepEqual(
    SEARCH_ENGINE_PRESETS.map((preset) => preset.name),
    ['Google', 'GitHub', 'Wikipedia', 'DuckDuckGo'],
  );

  assert.equal(
    normalizeTemplateUrl('http://WWW.GOOGLE.COM/search/?q={query}'),
    normalizeTemplateUrl('https://google.com/search?q={query}'),
  );
  assert.equal(
    normalizeTemplateUrl('https://duckduckgo.com?q={query}'),
    normalizeTemplateUrl('https://duckduckgo.com/?q={query}'),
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
  ];

  assert.deepEqual(
    availableSearchPresets(library).map((preset) => preset.name),
    ['GitHub', 'Wikipedia', 'DuckDuckGo'],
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
    ['G', 'GitHub', 'Wikipedia', 'DuckDuckGo'],
  );

  fallbacks[1].run('quick-library');
  assert.deepEqual(opened, ['https://github.com/search?q=quick-library']);

  const afterDelete = added.filter((item) => item.name !== 'Wikipedia');
  assert.deepEqual(
    availableSearchPresets(afterDelete).map((preset) => preset.name),
    ['Wikipedia'],
  );
});

test('linkFallbacks skips templates already matched by direct keyword search', () => {
  const items = [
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
    linkFallbacks(items, 'Google rust', () => {}).map((fb) => fb.id),
    ['tpl-github'],
  );
  assert.deepEqual(
    linkFallbacks(items, '  google   rust async  ', () => {}).map((fb) => fb.id),
    ['tpl-github'],
  );
  assert.deepEqual(
    linkFallbacks(items, 'link Google rust', () => {}, ['link', 'links']).map((fb) => fb.id),
    ['tpl-github'],
  );
  assert.deepEqual(
    linkFallbacks(items, 'Google', () => {}).map((fb) => fb.id),
    ['tpl-google', 'tpl-github'],
  );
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
