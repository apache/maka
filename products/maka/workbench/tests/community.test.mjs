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
  communityProblem,
  communityRepository,
  communitySearchUrl,
  inspectCommunity,
  searchCommunity,
} from '../app/community.ts';

test('GitHub search keeps the selected topic, pagination and filters under client control', async () => {
  const { url } = communitySearchUrl('看板 topic:else archived:true', 40, 'room');
  const search = new URL(url);
  assert.equal(search.origin, 'https://api.github.com');
  assert.deepEqual(Object.fromEntries(search.searchParams), {
    q: 'topic:maka-room-plugin archived:false fork:true 看板 topic else archived true',
    page: '40',
    per_page: '25',
    sort: 'stars',
    order: 'desc',
  });
  assert.throws(() => communitySearchUrl('', 41, 'default'), /page/);
  for (const name of ['acme/..', 'a/b/c', 'org/repo?branch=main', 'host/%2e']) {
    await assert.rejects(inspectCommunity(name, 'en'), /repository name/);
  }
});

test('unreleased HEAD supplies display metadata but cannot create a release or advertise an update', () => {
  const head = {
    version: '9.0.0',
    displayName: 'Timer',
    application: {
      ui: {
        contributions: {
          timer: { kind: 'view', contract: 'maka.quick-launcher.tool' },
        },
      },
    },
  };
  const repo = (release) => communityRepository('acme/timer', 'en', 'About', release, head);
  const unavailable = repo(null);
  assert.equal(unavailable.installable, false);
  assert.equal(unavailable.version, null);
  assert.equal(unavailable.category, 'quick');
  assert.equal(repo({ tag: 'rolling', manifest: null }).version, null);
  assert.equal(repo({ tag: 'v1.2.3-rc.1+4', manifest: null }).version, 'v1.2.3-rc.1+4');
});

const json = (body, status = 200) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  });

test('community release lookup uses the host probe and raw manifests without GitHub API release calls', async () => {
  const urls = [];
  const probes = [];
  const previousFetch = globalThis.fetch;
  globalThis.fetch = async (input) => {
    const url = String(input);
    urls.push(url);
    if (url === 'https://raw.githubusercontent.com/acme/timer/v1.2.3/maka.extension.json')
      return json({ id: 'acme.timer', version: '1.2.3', displayName: 'Timer' });
    throw new Error('Unexpected URL ' + url);
  };
  const releaseProbe = async (repo) => {
    probes.push(repo);
    return { installable: true, tag: 'v1.2.3' };
  };
  try {
    const repo = await inspectCommunity('acme/timer', 'en', 'About', true, releaseProbe);
    assert.equal(repo.installable, true);
    assert.equal(repo.version, '1.2.3');
    assert.equal(repo.title, 'Timer');
    assert.deepEqual(probes, ['acme/timer']);
    assert.deepEqual(urls, [
      'https://raw.githubusercontent.com/acme/timer/v1.2.3/maka.extension.json',
    ]);
  } finally {
    globalThis.fetch = previousFetch;
  }
});

test('a release without plugin.maka-plugin is not installable and keeps HEAD metadata', async () => {
  const urls = [];
  const previousFetch = globalThis.fetch;
  globalThis.fetch = async (input) => {
    const url = String(input);
    urls.push(url);
    if (url === 'https://raw.githubusercontent.com/acme/timer/HEAD/maka.extension.json')
      return json({ id: 'acme.timer', displayName: 'Timer HEAD' });
    throw new Error('Unexpected URL ' + url);
  };
  try {
    const repo = await inspectCommunity('acme/timer', 'en', 'About', true, async () => ({
      installable: false,
      tag: null,
    }));
    assert.equal(repo.installable, false);
    assert.equal(repo.version, null);
    assert.equal(repo.title, 'Timer HEAD');
    assert.deepEqual(urls, [
      'https://raw.githubusercontent.com/acme/timer/HEAD/maka.extension.json',
    ]);
  } finally {
    globalThis.fetch = previousFetch;
  }
});

test('native release redirects are probed without the GitHub API', async () => {
  const urls = [];
  const previousFetch = globalThis.fetch;
  globalThis.fetch = async (input) => {
    const url = String(input);
    urls.push(url);
    if (url === 'https://github.com/acme/timer/releases/latest/download/plugin.maka-plugin')
      return new Response(null, {
        status: 302,
        headers: {
          location: 'https://github.com/acme/timer/releases/download/v1.2.3/plugin.maka-plugin',
        },
      });
    if (url === 'https://github.com/acme/timer/releases/download/v1.2.3/plugin.maka-plugin')
      return new Response(null, { status: 200 });
    if (url === 'https://raw.githubusercontent.com/acme/timer/v1.2.3/maka.extension.json')
      return json({ id: 'acme.timer', version: '1.2.3', displayName: 'Timer' });
    throw new Error('Unexpected URL ' + url);
  };
  try {
    const repo = await inspectCommunity('acme/timer', 'en', 'About');
    assert.equal(repo.installable, true);
    assert.equal(repo.version, '1.2.3');
    assert.equal(
      urls.some((url) => url.startsWith('https://api.github.com/')),
      false,
    );
    assert.equal(
      urls.at(-1),
      'https://raw.githubusercontent.com/acme/timer/v1.2.3/maka.extension.json',
    );
  } finally {
    globalThis.fetch = previousFetch;
  }
});

test('unreadable browser redirects fall back to the GitHub release API', async () => {
  const urls = [];
  const previousFetch = globalThis.fetch;
  globalThis.fetch = async (input) => {
    const url = String(input);
    urls.push(url);
    if (url === 'https://github.com/acme/timer/releases/latest/download/plugin.maka-plugin')
      throw new TypeError('Failed to fetch');
    if (url === 'https://api.github.com/repos/acme/timer/releases/latest')
      return json({ tag_name: 'v1.2.3', assets: [{ name: 'plugin.maka-plugin' }] });
    if (url === 'https://raw.githubusercontent.com/acme/timer/v1.2.3/maka.extension.json')
      return json({ id: 'acme.timer', version: '1.2.3', displayName: 'Timer' });
    throw new Error('Unexpected URL ' + url);
  };
  try {
    const repo = await inspectCommunity('acme/timer', 'en', 'About');
    assert.equal(repo.installable, true);
    assert.equal(repo.version, '1.2.3');
    assert.ok(urls.includes('https://api.github.com/repos/acme/timer/releases/latest'));
  } finally {
    globalThis.fetch = previousFetch;
  }
});

test('search release probes stay off per-repository GitHub API calls', async () => {
  const urls = [];
  const probes = [];
  const previousFetch = globalThis.fetch;
  globalThis.fetch = async (input) => {
    const url = String(input);
    urls.push(url);
    if (url.startsWith('https://api.github.com/search/repositories?'))
      return json({
        total_count: 2,
        items: [
          { full_name: 'acme/timer', description: 'Timer', topics: ['maka-plugin'] },
          { full_name: 'acme/board', description: 'Board', topics: ['maka-plugin'] },
        ],
      });
    if (url === 'https://raw.githubusercontent.com/acme/timer/v1.2.3/maka.extension.json')
      return json({ id: 'acme.timer', version: '1.2.3', displayName: 'Timer' });
    if (url === 'https://raw.githubusercontent.com/acme/board/v2.0.0/maka.extension.json')
      return json({ id: 'acme.board', version: '2.0.0', displayName: 'Board' });
    throw new Error('Unexpected URL ' + url);
  };
  const releaseProbe = async (repo) => {
    probes.push(repo);
    return { installable: true, tag: repo === 'acme/timer' ? 'v1.2.3' : 'v2.0.0' };
  };
  try {
    const page = await searchCommunity('', 1, 'en', 'default', releaseProbe);
    assert.equal(page.repositories.length, 2);
    assert.deepEqual(probes.sort(), ['acme/board', 'acme/timer']);
    const apiUrls = urls.filter((url) => url.startsWith('https://api.github.com/'));
    assert.equal(apiUrls.length, 1);
    assert.ok(apiUrls[0].startsWith('https://api.github.com/search/repositories?'));
  } finally {
    globalThis.fetch = previousFetch;
  }
});

test('search bounds release inspection fan-out', async () => {
  const previousFetch = globalThis.fetch;
  const items = Array.from({ length: 25 }, (_, index) => ({
    full_name: `acme/plugin-${index}`,
    description: 'Plugin',
    topics: ['maka-plugin'],
  }));
  globalThis.fetch = async (input) => {
    const url = String(input);
    if (url.startsWith('https://api.github.com/search/repositories?'))
      return json({ total_count: items.length, items });
    if (url.startsWith('https://raw.githubusercontent.com/'))
      return json({ id: 'acme.plugin', displayName: 'Plugin' });
    throw new Error('Unexpected URL ' + url);
  };
  let active = 0;
  let peak = 0;
  let probes = 0;
  const releaseProbe = async () => {
    probes++;
    active++;
    peak = Math.max(peak, active);
    await new Promise((resolve) => setImmediate(resolve));
    active--;
    return { installable: true, tag: 'v1.0.0' };
  };
  try {
    const page = await searchCommunity('', 1, 'en', 'default', releaseProbe);
    assert.equal(page.repositories.length, 25);
    assert.equal(probes, 25);
    assert.ok(peak <= 6, `expected at most 6 concurrent probes, saw ${peak}`);
  } finally {
    globalThis.fetch = previousFetch;
  }
});

test('search surfaces host release probe failures instead of hiding install actions', async () => {
  const previousFetch = globalThis.fetch;
  const urls = [];
  globalThis.fetch = async (input) => {
    const url = String(input);
    urls.push(url);
    if (url.startsWith('https://api.github.com/search/repositories?'))
      return json({
        total_count: 1,
        items: [{ full_name: 'acme/timer', description: 'Timer', topics: ['maka-plugin'] }],
      });
    throw new Error('Unexpected URL ' + url);
  };
  const failure = Object.assign(new Error('unavailable'), {
    name: 'HostOfflineError',
    status: 503,
  });
  const releaseProbe = async () => {
    throw failure;
  };
  try {
    await assert.rejects(
      searchCommunity('', 1, 'en', 'default', releaseProbe),
      (error) => error === failure,
    );
    assert.equal(
      urls.some((url) => url.startsWith('https://raw.githubusercontent.com/')),
      false,
    );
  } finally {
    globalThis.fetch = previousFetch;
  }
});

test('search stops scheduling inspections after the first failure', async () => {
  const previousFetch = globalThis.fetch;
  const items = Array.from({ length: 10 }, (_, index) => ({
    full_name: `acme/plugin-${index}`,
    description: 'Plugin',
    topics: ['maka-plugin'],
  }));
  globalThis.fetch = async (input) => {
    const url = String(input);
    if (url.startsWith('https://api.github.com/search/repositories?'))
      return json({ total_count: items.length, items });
    if (url.startsWith('https://raw.githubusercontent.com/'))
      return json({ id: 'acme.plugin', displayName: 'Plugin' });
    throw new Error('Unexpected URL ' + url);
  };
  const probes = [];
  const releaseProbe = async (repo) => {
    probes.push(repo);
    if (repo === 'acme/plugin-0') throw new Error('probe failed');
    return { installable: true, tag: 'v1.0.0' };
  };
  try {
    await assert.rejects(searchCommunity('', 1, 'en', 'default', releaseProbe), /probe failed/);
    await new Promise((resolve) => setTimeout(resolve, 20));
    assert.ok(probes.length <= 6, `expected at most 6 probes, saw ${probes.length}`);
    assert.equal(probes.includes('acme/plugin-9'), false);
  } finally {
    globalThis.fetch = previousFetch;
  }
});

test('search keeps healthy results when native manifest metadata times out', async () => {
  const previousFetch = globalThis.fetch;
  const urls = [];
  const timeout = () => Object.assign(new Error('timed out'), { name: 'TimeoutError' });
  globalThis.fetch = async (input) => {
    const url = String(input);
    urls.push(url);
    if (url.startsWith('https://api.github.com/search/repositories?'))
      return json({
        total_count: 2,
        items: [
          { full_name: 'acme/timer', description: 'Timer', topics: ['maka-plugin'] },
          { full_name: 'acme/board', description: 'Board', topics: ['maka-plugin'] },
        ],
      });
    for (const name of ['acme/timer', 'acme/board']) {
      if (url === `https://github.com/${name}/releases/latest/download/plugin.maka-plugin`)
        return new Response(null, {
          status: 302,
          headers: {
            location: `https://github.com/${name}/releases/download/v1.0.0/plugin.maka-plugin`,
          },
        });
      if (url === `https://github.com/${name}/releases/download/v1.0.0/plugin.maka-plugin`)
        return new Response(null, { status: 200 });
    }
    if (url === 'https://raw.githubusercontent.com/acme/timer/v1.0.0/maka.extension.json')
      return json({ id: 'acme.timer', version: '1.0.0', displayName: 'Timer' });
    if (
      url === 'https://raw.githubusercontent.com/acme/board/v1.0.0/maka.extension.json' ||
      url === 'https://raw.githubusercontent.com/acme/board/HEAD/maka.extension.json'
    )
      throw timeout();
    throw new Error('Unexpected URL ' + url);
  };
  try {
    const page = await searchCommunity('', 1, 'en', 'default');
    assert.equal(page.repositories.length, 2);
    assert.equal(page.repositories.find((repo) => repo.name === 'acme/timer')?.title, 'Timer');
    const board = page.repositories.find((repo) => repo.name === 'acme/board');
    assert.equal(board?.installable, true);
    assert.equal(board?.version, 'v1.0.0');
    assert.equal(board?.title, '');
    assert.ok(
      urls.includes('https://raw.githubusercontent.com/acme/board/v1.0.0/maka.extension.json'),
    );
    assert.equal(
      urls.includes('https://raw.githubusercontent.com/acme/board/HEAD/maka.extension.json'),
      false,
    );
  } finally {
    globalThis.fetch = previousFetch;
  }
});

test('direct GitHub HTTP statuses keep network failure classification', async () => {
  const previousFetch = globalThis.fetch;
  const translate = (key) => 'translated:' + key;
  try {
    for (const status of [408, 502, 503, 504]) {
      globalThis.fetch = async (input) => {
        const url = String(input);
        if (url.startsWith('https://api.github.com/search/repositories?'))
          return json({ message: 'unavailable' }, status);
        throw new Error('Unexpected URL ' + url);
      };
      await assert.rejects(searchCommunity('', 1, 'en', 'default'), (error) => {
        assert.equal(error.status, status);
        assert.equal(communityProblem(error, translate), 'GitHub · translated:Could not connect.');
        return true;
      });
    }
  } finally {
    globalThis.fetch = previousFetch;
  }
});

test('community network failures become a translated connection problem', () => {
  const translate = (key) => 'translated:' + key;
  assert.equal(
    communityProblem(new TypeError('Failed to fetch'), translate),
    'GitHub · translated:Could not connect.',
  );
  assert.equal(
    communityProblem(Object.assign(new Error('timed out'), { name: 'TimeoutError' }), translate),
    'GitHub · translated:Could not connect.',
  );
  assert.equal(
    communityProblem(Object.assign(new Error('offline'), { name: 'HostOfflineError' }), translate),
    'GitHub · translated:Could not connect.',
  );
  assert.equal(
    communityProblem(Object.assign(new Error('offline'), { name: 'NetworkError' }), translate),
    'GitHub · translated:Could not connect.',
  );
  assert.equal(
    communityProblem(Object.assign(new Error('unavailable'), { status: 503 }), translate),
    'GitHub · translated:Could not connect.',
  );
  assert.equal(
    communityProblem(new Error('Invalid GitHub repository name'), translate),
    'Error: Invalid GitHub repository name',
  );
});

test('published room metadata takes precedence and keeps companion spaces and localizations', () => {
  const manifest = {
    id: 'acme.board',
    version: '1.2.3',
    displayName: 'Board',
    localizations: { 'zh-CN': { displayName: '看板', description: '任务' } },
    roomSpaces: [
      {},
      {
        id: 'room',
        displayName: ' Board ',
        defaultCompanionSpaces: ['chat', null],
        capabilities: ['draw', 42],
      },
    ],
  };
  const found = communityRepository(
    'acme/board',
    'zh-CN',
    'repo',
    { tag: 'rolling', manifest },
    null,
  );
  assert.deepEqual(found, {
    name: 'acme/board',
    title: '看板',
    description: '任务',
    id: 'acme.board',
    version: '1.2.3',
    category: 'room',
    installable: true,
    roomSpaces: [
      {
        id: 'room',
        displayName: 'Board',
        description: '',
        defaultCompanionSpaces: ['chat'],
        capabilities: ['draw'],
      },
    ],
  });
});
