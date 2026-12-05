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
import { filterSettings } from '../app/settingsSearch.ts';
import { historyAtSelection, shouldRememberQuery } from '../app/quick-input-history.ts';
import {
  hasQuickPanelContribution,
  openQuickToolPanel,
  openQuickToolSettings,
  quickPanelTarget,
} from '../app/quick-tool-host.ts';
import {
  remember,
  DEFAULT_LIMIT,
} from '../../../../plugins/application/clipboard-history/history.ts';
import {
  draftProblem,
  expandLink,
  librarySearchTerms,
  websiteUrl,
  parseLibrary,
} from '../../../../plugins/application/quick-library/library.ts';
import { symbols } from '../../../../plugins/application/symbols/symbols.ts';
import { afterKeyword, search } from '../../../../plugins/shared/quick-search.ts';
import {
  homeRecommendations,
  selectedRowIndex,
  MAX_USAGE,
  parseUsage,
  ranked,
  recommended,
  recordUse,
} from '../app/quick-results.ts';
import {
  choose,
  entryMatch,
  normalAlias,
  parseChoices,
  recordable,
} from '../app/quick-commands.ts';

import {
  pathLabel,
  supportsFileSearch,
} from '../../../../plugins/application/file-search/paths.ts';

test('file search exposes only native tools and preserves drive, share and macOS paths', () => {
  assert.deepEqual(['windows', 'macos', 'linux'].map(supportsFileSearch), [true, true, false]);
  for (const [path, detail] of [
    ['C:\\报告', 'C:\\'],
    ['C:/Users/me\\报告', 'C:/Users/me'],
    ['\\\\server\\share\\报告', '\\\\server\\share'],
  ]) {
    assert.deepEqual(pathLabel(path, 'windows'), { title: '报告', detail });
  }
  for (const os of ['windows', 'macos'])
    assert.deepEqual(pathLabel('README', os), { title: 'README', detail: '' });
  assert.deepEqual(pathLabel('/Users/me/docs/a\\b', 'macos'), { title: 'a\\b', detail: '~/docs' });
});

const names = (item) => [item];
const find = (items, query) =>
  ranked(
    search(items, query, [], names, true).map(({ item, match }) => ({ key: item, match, item })),
    {},
  ).map(({ item }) => item);

test('better matches come first', () => {
  const items = ['Screen Sharing', 'Bitmap', 'Road map', 'Map Editor', 'Maps'];
  assert.deepEqual(find(items, 'map'), ['Map Editor', 'Maps', 'Road map', 'Bitmap']);
  assert.deepEqual(find(items, 'zzz'), []);
});

test('one letter only matches the start of a word', () => {
  assert.deepEqual(find(['Bitmap', 'Road map'], 'm'), ['Road map']);
});

test('a keyword lists everything, and text after it searches only that tool', () => {
  const offered = (query) => search(['alpha', 'beta'], query, ['cb'], names).map((f) => f.item);
  assert.deepEqual(offered('cb'), ['alpha', 'beta']);
  assert.deepEqual(offered('cb be'), ['beta']);
  assert.deepEqual(offered('beta'), []);
});

test('among equal matches the most used comes first', () => {
  const at = 1_000_000;
  let usage = recordUse({}, 'b', at);
  usage = recordUse(usage, 'b', at + 1);
  usage = recordUse(usage, 'c', at + 2);
  const candidates = ['a', 'c', 'b'].map((key) => ({ key, match: 1 }));
  assert.deepEqual(
    ranked(candidates, usage).map(({ key }) => key),
    ['b', 'c', 'a'],
  );
  assert.deepEqual(
    ranked(
      [
        { key: 'b', match: 2 },
        { key: 'a', match: 0 },
      ],
      usage,
    ).map(({ key }) => key),
    ['a', 'b'],
  );
});

test('only used, rememberable results are recommended', () => {
  const usage = recordUse({}, 'used', 1);
  const candidates = [
    { key: 'unused', remembered: true },
    { key: 'used', remembered: true },
  ];
  assert.deepEqual(
    recommended(candidates, usage).map(({ key }) => key),
    ['used'],
  );
  assert.deepEqual(recommended([{ key: 'used', remembered: false }], usage), []);
});

test('cold-start home recommendations wait for usage load and pick curated starters', () => {
  const tools = [
    'maka.quick-library/links',
    'maka.symbols/symbols',
    'maka.screenshot/capture',
    'maka.clipboard-history/history',
    'maka.applications/search',
    'maka.conversations/bot',
  ];
  const id = (tool) => tool;
  assert.deepEqual(homeRecommendations([], tools, id, false), []);
  assert.deepEqual(homeRecommendations([], tools, id, true), [
    'maka.conversations/bot',
    'maka.applications/search',
    'maka.clipboard-history/history',
    'maka.screenshot/capture',
  ]);
  assert.deepEqual(homeRecommendations([], tools.slice(0, 4), id, true), []);
  assert.deepEqual(homeRecommendations(['reply'], tools, id, true), ['reply']);
});

test('unread answers lead recommendations by reply time and do not require prior use', () => {
  const usage = recordUse({}, 'app', 100);
  const app = { key: 'app', remembered: true };
  const older = { key: 'old reply', remembered: false, recommendedAt: 15 };
  const newer = { key: 'new reply', remembered: false, recommendedAt: 20 };
  assert.deepEqual(recommended([app, older, newer], usage), [newer, older, app]);
  assert.deepEqual(recommended([app, older], usage), [older, app]);
});

test('usage stays bounded by forgetting the least recent', () => {
  let usage = {};
  for (let at = 0; at <= MAX_USAGE; at += 1) usage = recordUse(usage, `key-${at}`, at);
  assert.equal(Object.keys(usage).length, MAX_USAGE);
  assert.equal(usage['key-0'], undefined);
  assert.deepEqual(parseUsage(JSON.stringify(usage)), usage);
  assert.deepEqual(parseUsage(null), {});
  assert.throws(() => parseUsage('[]'));
});

test('a keyword must stand alone, so ordinary questions are not captured', () => {
  assert.equal(afterKeyword('cb hello', ['cb']), 'hello');
  assert.equal(afterKeyword('CB', ['cb']), '');
  assert.equal(afterKeyword('cbs news', ['cb']), null);
  assert.equal(afterKeyword('文件 报告', ['f', '文件']), '报告');
});

test('symbols are found through their terms', () => {
  assert.deepEqual(
    search(symbols, 'sym rocket', ['sym'], ([, terms]) => [terms]).map(
      ({ item: [character] }) => character,
    ),
    ['🚀'],
  );
});

test('a template link receives the typed text encoded', () => {
  assert.equal(
    expandLink('https://example.com/search?q={query}', 'a&b c'),
    'https://example.com/search?q=a%26b%20c',
  );
});

test('top-level search finds a saved link by domain or display name', () => {
  const link = { id: 'google', kind: 'link', name: '谷歌', value: 'https://www.google.com/maps' };
  for (const query of ['google', 'google.com', '谷歌', 'link google']) {
    const scoped = afterKeyword(query, ['link']) !== null;
    const matches = search(
      [link],
      query,
      ['link'],
      (item) => librarySearchTerms(item, scoped),
      true,
    );
    assert.deepEqual(
      matches.map(({ item }) => item.id),
      ['google'],
    );
  }
});

test('website shorthand opens over HTTPS and preserves search placeholders', () => {
  assert.equal(websiteUrl(' example.com '), 'https://example.com');
  assert.equal(websiteUrl('localhost:3000/path'), 'https://localhost:3000/path');
  assert.equal(websiteUrl('http://example.com'), 'http://example.com');
  assert.equal(
    expandLink(websiteUrl('www.example.com/search?q={query}'), 'a b'),
    'https://www.example.com/search?q=a%20b',
  );
  for (const invalid of ['', '/path', 'ftp://example.com', 'https://', 'two words'])
    assert.equal(websiteUrl(invalid), null);
});

test('a library entry is validated before it is saved', () => {
  const draft = { id: null, kind: 'snippet', name: 'Sign-off', value: 'Regards' };
  assert.equal(draftProblem(draft), null);
  assert.equal(draftProblem({ ...draft, name: '  ' }), 'Enter a name');
  assert.equal(draftProblem({ ...draft, value: ' ' }), 'Enter some content');
  const link = { ...draft, kind: 'link' };
  assert.equal(
    draftProblem({ ...link, value: 'javascript:alert(1)' }),
    'Enter a valid website address',
  );
  assert.equal(
    draftProblem({ ...link, searchEngine: true, value: 'https://example.com/' }),
    'Include {query} in the search URL',
  );
  assert.equal(
    draftProblem({ ...link, searchEngine: true, value: 'https://example.com/{query}' }),
    null,
  );
  assert.equal(draftProblem({ ...link, value: 'https://example.com/{query}' }), null);
});

test('damaged library data is an error rather than an empty library', () => {
  assert.deepEqual(parseLibrary(null), []);
  assert.throws(() => parseLibrary('{}'));
  assert.throws(() => parseLibrary('not json'));
});

test('clipboard history preserves format, deduplicates file groups and respects its limit', () => {
  const entry = (change, format, data, paths = []) => ({ change, format, data, paths });
  const pdf = entry(1, 'com.adobe.pdf', 'YQ==');
  const image = entry(2, 'public.png', pdf.data);
  const files = entry(3, 'public.file-url', '', ['/tmp/one.pdf', '/tmp/two.png']);
  const again = { ...files, change: 5 };
  assert.deepEqual(remember([files, image, pdf], again, DEFAULT_LIMIT), [again, image, pdf]);
  let history = [];
  for (let i = 0; i < 55; i++)
    history = remember(history, entry(i, 'public.utf8-plain-text', String(i)), DEFAULT_LIMIT);
  assert.equal(history.length, DEFAULT_LIMIT);
  assert.equal(history[0].data, '54');
});

test('a command keeps its shortcut and alias until both are cleared', () => {
  let choices = choose({}, 'shot', { shortcut: 'cmd+shift+2' });
  choices = choose(choices, 'shot', { alias: 'ss' });
  assert.deepEqual(choices, { shot: { shortcut: 'cmd+shift+2', alias: 'ss' } });
  choices = choose(choices, 'shot', { shortcut: null });
  assert.deepEqual(choices, { shot: { alias: 'ss' } });
  assert.deepEqual(choose(choices, 'shot', { alias: '' }), {});
  assert.deepEqual(parseChoices(JSON.stringify(choices)), choices);
  assert.deepEqual(parseChoices(null), {});
  assert.throws(() => parseChoices('[]'));
  assert.throws(() => parseChoices('{"shot":{"alias":1}}'));
});

test('exact keywords and custom aliases outrank an exact result, while prefixes stay searches', () => {
  const keywords = ['note', 'notes', '笔记'];
  assert.equal(entryMatch('note', 'memo', keywords), -1);
  assert.equal(entryMatch('笔记', 'memo', keywords), -1);
  assert.equal(entryMatch(' MEMO ', 'memo', keywords), -2);
  assert.equal(entryMatch('not', 'memo', keywords), null);
  assert.equal(entryMatch('notebook', 'memo', keywords), null);
  assert.equal(normalAlias(' My Alias '), 'myalias');
});

test('a recorded shortcut needs a modifier that does not type text', () => {
  const keys = new Set(recordable(true));
  for (const taken of ['cmd+shift+s', 'ctrl+alt+space', 'alt+1', 'f5', 'cmd+ctrl+alt+shift+f12'])
    assert.ok(keys.has(taken), taken);
  for (const typed of ['s', 'shift+s', 'space', 'enter']) assert.ok(!keys.has(typed), typed);
  // The platform keeps these, and binding one throws.
  for (const kept of ['cmd+q', 'cmd+h', 'cmd+alt+h', 'cmd+m', 'cmd+ctrl+f'])
    assert.ok(!keys.has(kept), kept);
  assert.ok(!new Set(recordable(false)).has('alt+f4'));
  assert.ok(new Set(recordable(false)).has('cmd+q'));
});

test('Up enters search history only at the first result and Down restores the draft', () => {
  const history = ['older', 'newer'];
  const idle = { index: -1, draft: '', text: '' };
  for (const i of [2, 1]) assert.equal(historyAtSelection(history, i, idle, 'draft', -1), null);
  const first = historyAtSelection(history, 0, idle, 'draft', -1);
  assert.equal(first.text, 'newer');
  assert.equal(historyAtSelection(history, 0, first, first.text, -1).text, 'older');
  const back = historyAtSelection(history, 0, first, first.text, 1);
  assert.equal(back.text, 'draft');
  assert.equal(historyAtSelection(history, -1, first, first.text, 1).text, 'draft');
  assert.equal(historyAtSelection(history, 0, back, back.text, 1), null);
  assert.equal(historyAtSelection([], 0, idle, 'draft', -1), null);
});

test('settings search combines tool names, Chinese keywords and custom aliases', () => {
  const command = {
    page: 'quickTools',
    id: 'paste',
    title: 'Paste',
    group: 'Clipboard',
    keywords: ['剪贴板', 'paste-last'],
  };
  const section = { page: 'general', id: null, title: 'General', group: '', keywords: ['通用'] };
  assert.deepEqual(filterSettings([section, command], 'CLIPBOARD  paste-last'), [command]);
  assert.deepEqual(filterSettings([section, command], '剪贴板'), [command]);
  assert.deepEqual(filterSettings([section, command], '通用'), [section]);
  assert.deepEqual(filterSettings([section, command], '通用 paste'), []);
});

test('launcher selection follows the row when results reorder and clamps when it disappears', () => {
  const chosen = { key: 'b', index: 1 };
  const rows = (...keys) => keys.map((key) => ({ key }));
  assert.equal(selectedRowIndex(rows('a', 'b', 'c'), chosen), 1);
  assert.equal(selectedRowIndex(rows('c', 'a', 'b'), chosen), 2);
  assert.equal(selectedRowIndex(rows('c'), chosen), 0);
  assert.equal(selectedRowIndex([], chosen), -1);
  assert.equal(selectedRowIndex(rows('c', 'b'), null), 0);
});

test('launcher selection stays on a tool also shown in recommendations', () => {
  const rows = [
    'bot',
    'applications',
    'clipboard',
    'screenshot',
    'dictation',
    'clipboard',
    'symbols',
  ].map((key) => ({ key }));
  assert.equal(selectedRowIndex(rows, { key: 'clipboard', index: 5 }), 5);
});

test('openQuickToolSettings guards enabled/conversing state, clears surfaces, and opens settings', async () => {
  const makeHost = ({
    initiallyOpen = false,
    enabled = true,
    conversing = false,
    closeResult = true,
    onClose = null,
    pages = new Set(['menu-bar']),
    surface = { editor: 'draft', reading: true, failure: 'err' },
  } = {}) => {
    let isEnabled = enabled;
    let opened = initiallyOpen;
    let isConversing = conversing;
    let shown = 0;
    let cleared = 0;
    let closedCalls = 0;
    let batched = 0;
    let currentPage = null;
    let editor = surface.editor;
    let reading = surface.reading;
    let failure = surface.failure;
    return {
      setEnabled: (next) => {
        isEnabled = next;
      },
      pages,
      host: {
        enabled: () => isEnabled,
        hasPage: (tool) => pages.has(tool),
        opened: () => opened,
        conversing: () => isConversing,
        close: async () => {
          closedCalls++;
          onClose?.();
          if (closeResult) {
            isConversing = false;
            opened = false;
          }
          return closeResult;
        },
        show: () => {
          shown++;
          opened = true;
          editor = null;
          reading = false;
          failure = null;
          currentPage = null;
        },
        clearSurface: () => {
          cleared++;
          editor = null;
          reading = false;
          failure = null;
          currentPage = null;
        },
        batch: (run) => {
          batched++;
          run();
        },
        setPage: (tool) => {
          currentPage = tool;
        },
      },
      state: () => ({
        opened,
        conversing: isConversing,
        shown,
        cleared,
        closedCalls,
        batched,
        currentPage,
        editor,
        reading,
        failure,
      }),
    };
  };

  const closed = makeHost({ initiallyOpen: false });
  assert.equal(openQuickToolSettings('menu-bar', closed.host), true);
  assert.deepEqual(closed.state(), {
    opened: true,
    conversing: false,
    shown: 1,
    cleared: 0,
    closedCalls: 0,
    batched: 1,
    currentPage: 'menu-bar',
    editor: null,
    reading: false,
    failure: null,
  });

  const open = makeHost({ initiallyOpen: true });
  assert.equal(openQuickToolSettings('menu-bar', open.host), true);
  assert.deepEqual(open.state(), {
    opened: true,
    conversing: false,
    shown: 0,
    cleared: 1,
    closedCalls: 0,
    batched: 1,
    currentPage: 'menu-bar',
    editor: null,
    reading: false,
    failure: null,
  });

  const missing = makeHost({ initiallyOpen: false });
  assert.equal(openQuickToolSettings('calculator', missing.host), false);
  assert.deepEqual(missing.state(), {
    opened: false,
    conversing: false,
    shown: 0,
    cleared: 0,
    closedCalls: 0,
    batched: 0,
    currentPage: null,
    editor: 'draft',
    reading: true,
    failure: 'err',
  });

  const disabled = makeHost({ initiallyOpen: true, enabled: false, conversing: true });
  assert.equal(openQuickToolSettings('menu-bar', disabled.host), false);
  assert.deepEqual(disabled.state(), {
    opened: true,
    conversing: true,
    shown: 0,
    cleared: 0,
    closedCalls: 0,
    batched: 0,
    currentPage: null,
    editor: 'draft',
    reading: true,
    failure: 'err',
  });

  const conversingAccepted = makeHost({
    initiallyOpen: true,
    conversing: true,
    closeResult: true,
  });
  assert.equal(await openQuickToolSettings('menu-bar', conversingAccepted.host), true);
  assert.deepEqual(conversingAccepted.state(), {
    opened: true,
    conversing: false,
    shown: 1,
    cleared: 0,
    closedCalls: 1,
    batched: 1,
    currentPage: 'menu-bar',
    editor: null,
    reading: false,
    failure: null,
  });

  const conversingCancelled = makeHost({
    initiallyOpen: true,
    conversing: true,
    closeResult: false,
  });
  assert.equal(await openQuickToolSettings('menu-bar', conversingCancelled.host), false);
  assert.deepEqual(conversingCancelled.state(), {
    opened: true,
    conversing: true,
    shown: 0,
    cleared: 0,
    closedCalls: 1,
    batched: 0,
    currentPage: null,
    editor: 'draft',
    reading: true,
    failure: 'err',
  });

  const disabledMidClose = makeHost({
    initiallyOpen: true,
    conversing: true,
    closeResult: true,
    onClose: () => disabledMidClose.setEnabled(false),
  });
  assert.equal(await openQuickToolSettings('menu-bar', disabledMidClose.host), false);
  assert.deepEqual(disabledMidClose.state(), {
    opened: false,
    conversing: false,
    shown: 0,
    cleared: 0,
    closedCalls: 1,
    batched: 0,
    currentPage: null,
    editor: 'draft',
    reading: true,
    failure: 'err',
  });

  const pageRemovedMidClose = makeHost({
    initiallyOpen: true,
    conversing: true,
    closeResult: true,
    onClose: () => pageRemovedMidClose.pages.delete('menu-bar'),
  });
  assert.equal(await openQuickToolSettings('menu-bar', pageRemovedMidClose.host), false);
  assert.deepEqual(pageRemovedMidClose.state(), {
    opened: false,
    conversing: false,
    shown: 0,
    cleared: 0,
    closedCalls: 1,
    batched: 0,
    currentPage: null,
    editor: 'draft',
    reading: true,
    failure: 'err',
  });
});

test('openQuickToolPanel guards enabled/conversing state, clears page/surfaces, and opens valid panels', async () => {
  const makeHost = ({
    initiallyOpen = false,
    enabled = true,
    canOpen = true,
    conversing = false,
    closeResult = true,
    onClose = null,
    currentPage = 'settings-page',
  } = {}) => {
    let isEnabled = enabled;
    let isAvailable = canOpen;
    let opened = initiallyOpen;
    let isConversing = conversing;
    let shown = 0;
    let cleared = 0;
    let closedCalls = 0;
    let batched = 0;
    let page = currentPage;
    let reading = true;
    let failure = 'err';
    let currentPanel = null;
    const checkedIds = [];
    return {
      setEnabled: (next) => {
        isEnabled = next;
      },
      setAvailable: (next) => {
        isAvailable = next;
      },
      checkedIds,
      host: {
        enabled: () => isEnabled,
        canOpen: (_tool, viewId) => {
          checkedIds.push(viewId);
          return isAvailable;
        },
        opened: () => opened,
        conversing: () => isConversing,
        close: async () => {
          closedCalls++;
          onClose?.();
          if (closeResult) {
            isConversing = false;
            opened = false;
          }
          return closeResult;
        },
        show: () => {
          shown++;
          opened = true;
          page = null;
          reading = false;
          failure = null;
          currentPanel = null;
        },
        clearSurface: () => {
          cleared++;
          page = null;
          reading = false;
          failure = null;
          currentPanel = null;
        },
        batch: (run) => {
          batched++;
          run();
        },
        setPanel: (next) => {
          currentPanel = next;
        },
      },
      state: () => ({
        opened,
        conversing: isConversing,
        shown,
        cleared,
        closedCalls,
        batched,
        page,
        reading,
        failure,
        currentPanel,
      }),
    };
  };

  const closed = makeHost({ initiallyOpen: false });
  assert.equal(openQuickToolPanel('notes', 'detailPanel', closed.host), true);
  assert.deepEqual(closed.checkedIds, ['detailPanel', 'detailPanel']);
  assert.deepEqual(closed.state(), {
    opened: true,
    conversing: false,
    shown: 1,
    cleared: 0,
    closedCalls: 0,
    batched: 1,
    page: null,
    reading: false,
    failure: null,
    currentPanel: { tool: 'notes', viewId: 'detailPanel' },
  });

  const openWithSettings = makeHost({ initiallyOpen: true, currentPage: 'notes' });
  assert.equal(openQuickToolPanel('notes', ' detailPanel ', openWithSettings.host), true);
  assert.deepEqual(openWithSettings.checkedIds, ['detailPanel', 'detailPanel']);
  assert.deepEqual(openWithSettings.state(), {
    opened: true,
    conversing: false,
    shown: 0,
    cleared: 1,
    closedCalls: 0,
    batched: 1,
    page: null,
    reading: false,
    failure: null,
    currentPanel: { tool: 'notes', viewId: 'detailPanel' },
  });

  const blank = makeHost({ initiallyOpen: false });
  assert.equal(openQuickToolPanel('notes', '   ', blank.host), false);
  assert.deepEqual(blank.checkedIds, []);
  assert.deepEqual(blank.state(), {
    opened: false,
    conversing: false,
    shown: 0,
    cleared: 0,
    closedCalls: 0,
    batched: 0,
    page: 'settings-page',
    reading: true,
    failure: 'err',
    currentPanel: null,
  });

  const globallyDisabled = makeHost({ initiallyOpen: true, enabled: false, conversing: true });
  assert.equal(openQuickToolPanel('notes', 'detailPanel', globallyDisabled.host), false);
  assert.deepEqual(globallyDisabled.state(), {
    opened: true,
    conversing: true,
    shown: 0,
    cleared: 0,
    closedCalls: 0,
    batched: 0,
    page: 'settings-page',
    reading: true,
    failure: 'err',
    currentPanel: null,
  });

  const unavailable = makeHost({ initiallyOpen: true, canOpen: false });
  assert.equal(openQuickToolPanel('notes', 'detailPanel', unavailable.host), false);
  assert.deepEqual(unavailable.state(), {
    opened: true,
    conversing: false,
    shown: 0,
    cleared: 0,
    closedCalls: 0,
    batched: 0,
    page: 'settings-page',
    reading: true,
    failure: 'err',
    currentPanel: null,
  });

  const conversingAccepted = makeHost({
    initiallyOpen: true,
    conversing: true,
    closeResult: true,
  });
  assert.equal(await openQuickToolPanel('notes', 'detailPanel', conversingAccepted.host), true);
  assert.deepEqual(conversingAccepted.state(), {
    opened: true,
    conversing: false,
    shown: 1,
    cleared: 0,
    closedCalls: 1,
    batched: 1,
    page: null,
    reading: false,
    failure: null,
    currentPanel: { tool: 'notes', viewId: 'detailPanel' },
  });

  const conversingCancelled = makeHost({
    initiallyOpen: true,
    conversing: true,
    closeResult: false,
  });
  assert.equal(await openQuickToolPanel('notes', 'detailPanel', conversingCancelled.host), false);
  assert.deepEqual(conversingCancelled.state(), {
    opened: true,
    conversing: true,
    shown: 0,
    cleared: 0,
    closedCalls: 1,
    batched: 0,
    page: 'settings-page',
    reading: true,
    failure: 'err',
    currentPanel: null,
  });

  const revokedMidClose = makeHost({
    initiallyOpen: true,
    conversing: true,
    closeResult: true,
    onClose: () => revokedMidClose.setAvailable(false),
  });
  assert.equal(await openQuickToolPanel('notes', 'detailPanel', revokedMidClose.host), false);
  assert.deepEqual(revokedMidClose.state(), {
    opened: false,
    conversing: false,
    shown: 0,
    cleared: 0,
    closedCalls: 1,
    batched: 0,
    page: 'settings-page',
    reading: true,
    failure: 'err',
    currentPanel: null,
  });

  const path = ['root', 'notes'];
  const target = quickPanelTarget(path, 'detailPanel');
  assert.deepEqual(target, { path: ['root', 'notes'], id: 'detailPanel' });
  target.path.push('mutated');
  assert.deepEqual(path, ['root', 'notes']);
});

test('hasQuickPanelContribution only accepts same-instance quickPanelView contributions', () => {
  const contract = 'maka.quick-launcher.panel';
  const contributions = [
    {
      id: 'detailPanel',
      instance: { path: ['root', 'notes'] },
      declaration: { kind: 'view', contract },
    },
    {
      id: 'otherToolPanel',
      instance: { path: ['root', 'other'] },
      declaration: { kind: 'view', contract },
    },
    {
      id: 'nestedPanel',
      instance: { path: ['root', 'notes', 'child'] },
      declaration: { kind: 'view', contract },
    },
    {
      id: 'wrongContractView',
      instance: { path: ['root', 'notes'] },
      declaration: { kind: 'view', contract: 'maka.quick-launcher.tool' },
    },
    {
      id: 'wrongKindPanel',
      instance: { path: ['root', 'notes'] },
      declaration: { kind: 'panel' },
    },
  ];

  assert.equal(
    hasQuickPanelContribution(contributions, ['root', 'notes'], 'detailPanel', contract),
    true,
  );
  assert.equal(
    hasQuickPanelContribution(contributions, ['root', 'notes'], ' detailPanel ', contract),
    true,
  );
  assert.equal(
    hasQuickPanelContribution(contributions, ['root', 'notes'], 'missingPanel', contract),
    false,
  );
  assert.equal(hasQuickPanelContribution(contributions, ['root', 'notes'], '   ', contract), false);
  assert.equal(
    hasQuickPanelContribution(contributions, ['root', 'notes'], 'otherToolPanel', contract),
    false,
  );
  assert.equal(
    hasQuickPanelContribution(contributions, ['root', 'notes'], 'nestedPanel', contract),
    false,
  );
  assert.equal(
    hasQuickPanelContribution(contributions, ['root', 'notes'], 'wrongContractView', contract),
    false,
  );
  assert.equal(
    hasQuickPanelContribution(contributions, ['root', 'notes'], 'wrongKindPanel', contract),
    false,
  );
});

test('shouldRememberQuery skips scoped tool queries and private quick items', () => {
  assert.equal(shouldRememberQuery(false), true);
  assert.equal(shouldRememberQuery(false, false), true);
  assert.equal(shouldRememberQuery(false, undefined), true);
  assert.equal(shouldRememberQuery(false, true), false);
  assert.equal(shouldRememberQuery(true, false), false);
  assert.equal(shouldRememberQuery(true, true), false);
});
