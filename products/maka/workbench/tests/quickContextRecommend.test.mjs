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
  contextualWeight,
  createFrontmostTracker,
  deduplicateHomeTools,
  entryRecommendedAt,
  entryTrailing,
  homeRecommendations,
  resolveEntryAliasTag,
  resolveRowPluginName,
  MAX_APPS_PER_ENTRY,
  MAX_RECOMMENDED,
  migrateUsage,
  normalizeAppId,
  parseLibraryToolKinds,
  ranked,
  recommended,
  recordUse,
  STARTER_COMMANDS,
  TIME_BUCKETS,
  timeBucketFor,
} from '../app/quick-results.ts';

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function localTimestamp(hour) {
  return new Date(2026, 4, 15, hour, 30, 0, 0).getTime();
}

test('contextual frecency boosts tools matching the frontmost app and preserves match-tier priority', () => {
  const now = localTimestamp(14);
  let usage = {};
  for (let i = 0; i < 6; i++) {
    usage = recordUse(usage, 'clipboard', now - (i + 1) * 60_000, { app: 'com.microsoft.VSCode' });
  }
  for (let i = 0; i < 9; i++) {
    usage = recordUse(usage, 'links', now - (i + 1) * 60_000, { app: 'com.apple.Safari' });
  }

  const candidates = [
    { key: 'clipboard', remembered: true, match: 1 },
    { key: 'links', remembered: true, match: 1 },
  ];

  assert.equal(
    recommended(candidates, usage, { app: 'com.microsoft.VSCode', now })[0].key,
    'clipboard',
  );
  assert.equal(recommended(candidates, usage, { app: 'com.apple.Safari', now })[0].key, 'links');
  assert.equal(
    ranked(candidates, usage, 10, { app: 'com.microsoft.VSCode', now })[0].key,
    'clipboard',
  );

  const exactMatch = [
    { key: 'clipboard', remembered: true, match: 2 },
    { key: 'links', remembered: true, match: 0 },
  ];
  assert.equal(ranked(exactMatch, usage, 10, { app: 'com.microsoft.VSCode', now })[0].key, 'links');
});

test('timeBucketFor partitions the 24-hour clock into 4 buckets and boosts matching-bucket tools', () => {
  assert.deepEqual(TIME_BUCKETS, ['morning', 'afternoon', 'evening', 'night']);
  assert.equal(timeBucketFor(localTimestamp(5)), 'morning');
  assert.equal(timeBucketFor(localTimestamp(11)), 'morning');
  assert.equal(timeBucketFor(localTimestamp(12)), 'afternoon');
  assert.equal(timeBucketFor(localTimestamp(17)), 'afternoon');
  assert.equal(timeBucketFor(localTimestamp(18)), 'evening');
  assert.equal(timeBucketFor(localTimestamp(22)), 'evening');
  assert.equal(timeBucketFor(localTimestamp(23)), 'night');
  assert.equal(timeBucketFor(localTimestamp(4)), 'night');

  let usage = {};
  const morningTs = localTimestamp(9);
  const eveningTs = localTimestamp(20);
  for (let i = 0; i < 4; i++) {
    usage = recordUse(usage, 'standup-note', morningTs + i * 1_000);
    usage = recordUse(usage, 'journal-note', eveningTs + i * 1_000);
  }
  const candidates = [
    { key: 'standup-note', remembered: true },
    { key: 'journal-note', remembered: true },
  ];
  assert.equal(recommended(candidates, usage, { bucket: 'morning' })[0].key, 'standup-note');
  assert.equal(recommended(candidates, usage, { bucket: 'evening' })[0].key, 'journal-note');
});

test('recordUse caps per-entry app buckets at MAX_APPS_PER_ENTRY and normalizes app ids', () => {
  assert.equal(normalizeAppId('  Com.Apple.Safari  '), 'com.apple.safari');
  assert.equal(normalizeAppId('   '), null);
  assert.equal(normalizeAppId(null), null);
  assert.equal(normalizeAppId('x'.repeat(200))?.length, 128);

  const base = localTimestamp(15);
  let usage = {};
  for (let i = 0; i < 3; i++) {
    usage = recordUse(usage, 'screenshot', base + i, { app: 'com.figma.Desktop' });
  }
  for (let i = 0; i < MAX_APPS_PER_ENTRY + 4; i++) {
    usage = recordUse(usage, 'screenshot', base + 100 + i, { app: `com.example.App${i}` });
  }

  const apps = usage.screenshot.apps;
  assert.ok(apps);
  assert.equal(Object.keys(apps).length, MAX_APPS_PER_ENTRY);
  assert.equal(apps['com.figma.desktop'], 3);
  const latestApp = `com.example.app${MAX_APPS_PER_ENTRY + 3}`;
  assert.equal(apps[latestApp], 1);
});

test('recordUse lets a 9th new app displace the lowest-count bucket and climb on subsequent uses', () => {
  const base = localTimestamp(15);
  let usage = {};
  let tick = 0;
  for (let i = 0; i < MAX_APPS_PER_ENTRY; i++) {
    const count = i + 2; // 2..9 across 8 established apps
    for (let j = 0; j < count; j++) {
      usage = recordUse(usage, 'screenshot', base + tick++, { app: `com.example.Old${i}` });
    }
  }

  assert.equal(Object.keys(usage.screenshot.apps).length, MAX_APPS_PER_ENTRY);
  assert.equal(usage.screenshot.apps['com.example.old0'], 2);

  // First use of a 9th app takes the last slot (replacing count=2) instead of starving.
  usage = recordUse(usage, 'screenshot', base + tick++, { app: 'com.example.NewApp' });
  assert.equal(Object.keys(usage.screenshot.apps).length, MAX_APPS_PER_ENTRY);
  assert.equal(usage.screenshot.apps['com.example.newapp'], 1);
  assert.equal(usage.screenshot.apps['com.example.old0'], undefined);
  assert.equal(usage.screenshot.apps['com.example.old1'], 3);
  assert.equal(usage.screenshot.apps['com.example.old7'], 9);

  // Subsequent uses accumulate naturally and climb past established apps.
  for (let i = 0; i < 4; i++) {
    usage = recordUse(usage, 'screenshot', base + tick++, { app: 'com.example.NewApp' });
  }
  assert.equal(usage.screenshot.apps['com.example.newapp'], 5);
  assert.equal(Object.keys(usage.screenshot.apps).length, MAX_APPS_PER_ENTRY);
  const rankedApps = Object.entries(usage.screenshot.apps).map(([app]) => app);
  assert.ok(
    rankedApps.indexOf('com.example.newapp') < rankedApps.indexOf('com.example.old2'),
    `expected newapp (5) to rank ahead of old2 (4), got ${rankedApps.join(', ')}`,
  );
});

test('legacy Used records score cleanly and migrateUsage preserves and merges contextual fields', () => {
  const now = localTimestamp(16);
  const legacyOnly = {
    'quick-library-ui/tool/uuid-1': { uses: 5, lastUsed: now - 10_000 },
  };
  assert.ok(contextualWeight(legacyOnly['quick-library-ui/tool/uuid-1'], { now }) > 5);

  const upgraded = recordUse(legacyOnly, 'quick-library-ui/tool/uuid-1', now, {
    app: 'com.apple.Terminal',
  });
  assert.equal(upgraded['quick-library-ui/tool/uuid-1'].uses, 6);
  assert.equal(upgraded['quick-library-ui/tool/uuid-1'].apps['com.apple.terminal'], 1);
  assert.equal(upgraded['quick-library-ui/tool/uuid-1'].buckets.afternoon, 1);

  const libraryKinds = parseLibraryToolKinds(
    JSON.stringify([{ id: 'uuid-1', kind: 'snippet', name: 'Sig', value: 'Hi' }]),
  );
  const raw = {
    'quick-library-ui/tool/uuid-1': {
      uses: 2,
      lastUsed: now - 5_000,
      apps: { 'com.apple.Safari': 2, 'com.figma.Desktop': 1 },
      buckets: { morning: 2 },
    },
    'quick-library-ui/snippets/uuid-1': {
      uses: 3,
      lastUsed: now,
      apps: { 'com.apple.safari': 1, 'com.microsoft.vscode': 2 },
      buckets: { morning: 1, afternoon: 2 },
    },
  };
  const { value, migrated } = migrateUsage(raw, libraryKinds);
  assert.equal(migrated, true);
  assert.deepEqual(value['quick-library-ui/snippets/uuid-1'], {
    uses: 5,
    lastUsed: now,
    apps: {
      'com.apple.safari': 3,
      'com.microsoft.vscode': 2,
      'com.figma.desktop': 1,
    },
    buckets: { morning: 3, afternoon: 2 },
  });
});

test('unread reminders always sort ahead of high-weight contextual items and dedupe by newest timestamp', () => {
  const now = localTimestamp(10);
  let usage = {};
  for (let i = 0; i < 40; i++) {
    usage = recordUse(usage, 'heavy-tool', now - 1_000, { app: 'com.microsoft.VSCode' });
  }
  const candidates = [
    { key: 'heavy-tool', remembered: true },
    { key: 'session-a', remembered: true, recommendedAt: now - 60_000 },
    { key: 'session-a', remembered: true, recommendedAt: now - 5_000 },
    { key: 'session-b', remembered: true, recommendedAt: now - 10_000 },
  ];

  const top = recommended(candidates, usage, { app: 'com.microsoft.VSCode', now });
  assert.deepEqual(
    top.map((item) => item.key),
    ['session-a', 'session-b', 'heavy-tool'],
  );
  assert.equal(top[0].recommendedAt, now - 5_000);
});

test('prototype property names never leak into usage lookups, ranking, or recommendations', () => {
  const now = localTimestamp(12);
  const protoCandidates = [
    { key: 'toString', remembered: true, match: 1 },
    { key: 'constructor', remembered: true, match: 1 },
    { key: '__proto__', remembered: true, match: 1 },
  ];

  assert.deepEqual(recommended(protoCandidates, {}, { app: 'toString', now }), []);

  let usage = {};
  usage = recordUse(usage, '__proto__', now, { app: 'constructor' });
  usage = recordUse(usage, 'toString', now, { app: '__proto__' });

  assert.equal(Object.getPrototypeOf(usage), Object.prototype);
  assert.equal(Object.hasOwn(usage, '__proto__'), true);
  assert.equal(usage['__proto__'].apps.constructor, 1);
  assert.equal(usage.toString.apps['__proto__'], 1);

  const rec = recommended(protoCandidates, usage, { app: 'constructor', now });
  assert.equal(rec[0].key, '__proto__');
  assert.equal(rec.length, 2);
  assert.equal(ranked(protoCandidates, usage, 10, { app: '__proto__', now })[0].key, 'toString');
});

test('homeRecommendations preserves starter experience for first-time users without collapsing or duplicating', () => {
  const tools = [
    ...STARTER_COMMANDS.map((id) => ({ key: `tool/${id}`, id })),
    { key: 'tool/maka.calculator/calc', id: 'maka.calculator/calc' },
  ];
  const commandId = (row) => row.id;

  // Cold start before usage loads must not flash starters.
  assert.deepEqual(homeRecommendations([], tools, commandId, false), []);

  // Fresh profile once loaded receives MAX_RECOMMENDED curated starters.
  const fresh = homeRecommendations([], tools, commandId, true);
  assert.equal(fresh.length, MAX_RECOMMENDED);
  assert.deepEqual(
    fresh.map((row) => row.id),
    STARTER_COMMANDS.slice(0, MAX_RECOMMENDED),
  );

  // Clicking 1 non-starter tool keeps 4 rows instead of collapsing to 1.
  const calc = tools[tools.length - 1];
  const afterOneNonStarter = homeRecommendations([calc], tools, commandId, true);
  assert.equal(afterOneNonStarter.length, MAX_RECOMMENDED);
  assert.deepEqual(
    afterOneNonStarter.map((row) => row.id),
    ['maka.calculator/calc', ...STARTER_COMMANDS.slice(0, MAX_RECOMMENDED - 1)],
  );

  // Clicking 1 starter tool deduplicates it and backfills the next starters.
  const firstStarter = tools[0];
  const afterOneStarter = homeRecommendations([firstStarter], tools, commandId, true);
  assert.equal(afterOneStarter.length, MAX_RECOMMENDED);
  assert.deepEqual(
    afterOneStarter.map((row) => row.id),
    STARTER_COMMANDS.slice(0, MAX_RECOMMENDED),
  );

  // Unread reminders stay strictly pinned first while starters backfill remaining slots.
  const unread = { key: 'chat/unread-1', id: 'chat/unread-1', recommendedAt: 100 };
  const withUnread = homeRecommendations([unread], tools, commandId, true);
  assert.equal(withUnread.length, MAX_RECOMMENDED);
  assert.equal(withUnread[0].key, 'chat/unread-1');

  // Once MAX_RECOMMENDED personalized items exist, starters are not mixed in.
  const fullPersonalized = [
    { key: 'p/1', id: 'p/1' },
    { key: 'p/2', id: 'p/2' },
    { key: 'p/3', id: 'p/3' },
    { key: 'p/4', id: 'p/4' },
  ];
  assert.deepEqual(
    homeRecommendations(fullPersonalized, tools, commandId, true).map((row) => row.key),
    ['p/1', 'p/2', 'p/3', 'p/4'],
  );

  // Small tool lists do not duplicate tools into starters.
  const fewTools = tools.slice(0, MAX_RECOMMENDED);
  assert.deepEqual(homeRecommendations([calc], fewTools, commandId, true), [calc]);
});

test('unread Baka entry is promoted ahead of frequent tools and restores frecency once read', () => {
  const now = localTimestamp(15);
  let usage = {};
  for (const key of ['apps', 'clipboard', 'screenshot', 'files']) {
    for (let i = 0; i < 8; i++) {
      usage = recordUse(usage, key, now - (i + 1) * 60_000);
    }
  }
  const frequentEntries = ['apps', 'clipboard', 'screenshot', 'files'].map((key) => ({
    key,
    remembered: true,
    recommendedAt: entryRecommendedAt({ unread: false }),
  }));

  // Without unread messages, an unused Baka entry is not forced into Recommended.
  const readBaka = {
    key: 'quick-chat-ui/tool/baka',
    remembered: true,
    recommendedAt: entryRecommendedAt({ unread: false, recommendedAt: undefined }),
  };
  assert.deepEqual(
    recommended([...frequentEntries, readBaka], usage, { now }).map((row) => row.key),
    ['apps', 'clipboard', 'screenshot', 'files'],
  );

  // With an unread timestamp, Baka jumps into Recommended and sorts newest-first with unread sessions.
  const olderSessionUnread = {
    key: 'quick-chat-ui/tool/session-1',
    remembered: false,
    recommendedAt: now - 30_000,
  };
  const newerBakaUnread = {
    key: 'quick-chat-ui/tool/baka',
    remembered: true,
    recommendedAt: entryRecommendedAt({ unread: true, recommendedAt: now - 5_000 }),
  };
  assert.deepEqual(
    recommended([olderSessionUnread, ...frequentEntries, newerBakaUnread], usage, { now }).map(
      (row) => row.key,
    ),
    ['quick-chat-ui/tool/baka', 'quick-chat-ui/tool/session-1', 'apps', 'clipboard'],
  );

  // Backward-compatible fallback: unread: true without recommendedAt still promotes above frecency.
  const legacyUnreadEntry = {
    key: 'plugin/unread-entry',
    remembered: true,
    recommendedAt: entryRecommendedAt({ unread: true }),
  };
  assert.equal(legacyUnreadEntry.recommendedAt, 0);
  assert.deepEqual(
    recommended([olderSessionUnread, ...frequentEntries, legacyUnreadEntry], usage, { now }).map(
      (row) => row.key,
    ),
    ['quick-chat-ui/tool/session-1', 'plugin/unread-entry', 'apps', 'clipboard'],
  );
});

test('entryTrailing returns structured shortcut and label parts without hardcoded spaces', () => {
  assert.deepEqual(
    entryTrailing({
      unread: true,
      trailing: '14:30',
      shortcutLabel: '⌘⇧B',
      commandLabel: 'Command',
    }),
    { label: '14:30' },
  );
  assert.deepEqual(
    entryTrailing({
      unread: false,
      trailing: '14:30',
      shortcutLabel: '⌘⇧B',
      commandLabel: 'Command',
    }),
    { shortcut: '⌘⇧B', label: 'Command' },
  );
  assert.deepEqual(
    entryTrailing({
      unread: true,
      trailing: undefined,
      shortcutLabel: '⌘⇧B',
      commandLabel: 'Command',
    }),
    { shortcut: '⌘⇧B', label: 'Command' },
  );
  assert.deepEqual(
    entryTrailing({
      unread: false,
      trailing: undefined,
      shortcutLabel: undefined,
      commandLabel: 'Command',
    }),
    { label: 'Command' },
  );
});

test('deduplicateHomeTools filters tools already promoted into Recommended', () => {
  const recommendedRows = [{ key: 'tool/baka' }, { key: 'tool/screenshot' }];
  const allTools = [
    { key: 'tool/baka' },
    { key: 'tool/notes' },
    { key: 'tool/screenshot' },
    { key: 'tool/calc' },
  ];
  assert.deepEqual(
    deduplicateHomeTools(recommendedRows, allTools).map((row) => row.key),
    ['tool/notes', 'tool/calc'],
  );
  assert.deepEqual(deduplicateHomeTools([], allTools), allTools);
  assert.deepEqual(deduplicateHomeTools(allTools, allTools), []);
});

test('resolveRowPluginName and resolveEntryAliasTag denoise redundant plugin names and implicit keywords', () => {
  assert.equal(resolveRowPluginName('Screenshot', 'Screenshot'), undefined);
  assert.equal(resolveRowPluginName('Notes', '  notes  '), undefined);
  assert.equal(resolveRowPluginName('Capture a screen region', 'Screenshot'), 'Screenshot');
  assert.equal(resolveRowPluginName('Calculator', undefined), undefined);

  assert.equal(resolveEntryAliasTag(undefined), undefined);
  assert.equal(resolveEntryAliasTag('   '), undefined);
  assert.equal(resolveEntryAliasTag(' ss '), 'ss');
});

test('createFrontmostTracker updates reactively without blocking open and drops stale results on close or blur', async () => {
  const requests = [];
  let opened = false;
  let enabled = true;
  let blurred = false;
  let currentApp = null;
  let currentOpenAt = 0;
  let clock = 1_000;

  const tracker = createFrontmostTracker({
    host: {
      frontmostApplication() {
        const req = deferred();
        requests.push(req);
        return req.promise;
      },
    },
    setApp: (app) => {
      currentApp = app;
    },
    setOpenAt: (at) => {
      currentOpenAt = at;
    },
    isActive: () => opened && enabled && !blurred,
    now: () => ++clock,
  });

  // Open synchronously without awaiting frontmostApplication.
  const firstOpen = tracker.refresh();
  opened = true;
  tracker.sync(opened, enabled);
  assert.equal(requests.length, 1);
  assert.equal(currentApp, null);
  assert.equal(currentOpenAt, 1_001);

  // currentOrCapture reuses the in-flight request without starting a duplicate IPC call.
  const reused = tracker.currentOrCapture();
  assert.equal(requests.length, 1);

  requests[0].resolve('  Com.Microsoft.VSCode ');
  assert.equal(await firstOpen, 'com.microsoft.vscode');
  assert.equal(await reused, 'com.microsoft.vscode');
  assert.equal(currentApp, 'com.microsoft.vscode');

  // Settled capture is reused without calling the host again while open.
  assert.equal(await tracker.currentOrCapture(), 'com.microsoft.vscode');
  assert.equal(requests.length, 1);

  // Rapid close + reopen invalidates stale tickets and never swallows reopen.
  opened = false;
  tracker.sync(opened, enabled);
  assert.equal(currentApp, null);

  const staleOpen = tracker.refresh();
  opened = true;
  tracker.sync(opened, enabled);
  assert.equal(requests.length, 2);

  // Blur clears frontmost app and invalidates the in-flight request.
  blurred = true;
  tracker.clear();
  requests[1].resolve('com.apple.Safari');
  assert.equal(await staleOpen, 'com.apple.safari');
  assert.equal(currentApp, null);

  // Standalone capture resolves to null on host error and never rejects.
  const errored = tracker.capture();
  assert.equal(requests.length, 3);
  requests[2].reject(new Error('permission denied'));
  assert.equal(await errored, null);
});
