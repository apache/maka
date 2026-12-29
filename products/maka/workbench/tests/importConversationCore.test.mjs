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
  describeImportPreviewFailure,
  encodeImportSettingsPage,
  formatImportBytes,
  formatImportToolPreview,
  groupImportEntries,
  importEntryKey,
  importToolDefaultPathHint,
  importToolSpec,
  inferImportProbeId,
  joinImportPath,
  mergeCatalogItems,
  parseImportSettingsPage,
  parseProbedImportTools,
  probeDefaultImportSources,
  serializeProbedImportTools,
} from '../app/importConversationCore.ts';

test('joinImportPath joins POSIX and Windows paths cleanly', () => {
  assert.equal(joinImportPath('/Users/alice', ['.claude']), '/Users/alice/.claude');
  assert.equal(
    joinImportPath('/Users/alice/', ['.local', 'share', 'opencode']),
    '/Users/alice/.local/share/opencode',
  );
  assert.equal(joinImportPath('/', ['.codex']), '/.codex');
  assert.equal(joinImportPath('C:\\Users\\Alice\\', ['.codex']), 'C:\\Users\\Alice\\.codex');
  assert.equal(
    joinImportPath('C:\\Users\\Alice', ['.local', 'share', 'opencode']),
    'C:\\Users\\Alice\\.local\\share\\opencode',
  );
});

test('mergeCatalogItems deduplicates and sorts descending by updatedAt', () => {
  const srcA = {
    id: 'src-a',
    name: 'Claude Code',
    location: { kind: 'claude_code', path: '/home/.claude' },
    path: '/home/.claude',
  };
  const srcB = {
    id: 'src-b',
    name: 'Codex',
    location: { kind: 'codex', path: '/home/.codex' },
    path: '/home/.codex',
  };
  const e1 = {
    id: '1',
    path: 'a.jsonl',
    title: 'Older',
    cwd: '/repo',
    updatedAt: 1000,
    archived: false,
    importedSessionId: null,
  };
  const e2 = {
    id: '2',
    path: 'b.jsonl',
    title: 'Newer',
    cwd: '/repo',
    updatedAt: 2000,
    archived: false,
    importedSessionId: 's-1',
  };
  const merged = mergeCatalogItems([
    { key: importEntryKey(srcA.id, e1), source: srcA, tool: 'claude_code', entry: e1 },
    { key: importEntryKey(srcB.id, e2), source: srcB, tool: 'codex', entry: e2 },
    { key: importEntryKey(srcA.id, e1), source: srcA, tool: 'claude_code', entry: e1 },
  ]);
  assert.deepEqual(
    merged.map((m) => m.entry.id),
    ['2', '1'],
  );
});

test('groupImportEntries buckets items into today, yesterday, this_week, earlier', () => {
  const now = new Date(2026, 11, 20, 15, 0, 0).getTime();
  const src = {
    id: 's',
    name: 'Codex',
    location: { kind: 'codex', path: '/.codex' },
    path: '/.codex',
  };
  const mk = (id, updatedAt) => ({
    key: id,
    source: src,
    tool: 'codex',
    entry: {
      id,
      path: id,
      title: id,
      cwd: null,
      updatedAt,
      archived: false,
      importedSessionId: null,
    },
  });
  const groups = groupImportEntries(
    [
      mk('t', new Date(2026, 11, 20, 9, 0, 0).getTime()),
      mk('y', new Date(2026, 11, 19, 18, 0, 0).getTime()),
      mk('w', new Date(2026, 11, 16, 12, 0, 0).getTime()),
      mk('e', new Date(2026, 11, 1, 12, 0, 0).getTime()),
      mk('n', null),
    ],
    now,
  );
  assert.deepEqual(
    groups.map((g) => [g.bucket, g.items.map((i) => i.entry.id)]),
    [
      ['today', ['t']],
      ['yesterday', ['y']],
      ['this_week', ['w']],
      ['earlier', ['e', 'n']],
    ],
  );
});

test('probeDefaultImportSources registers existing tools and rolls back OpenCode when database is missing', async () => {
  let revision = 0;
  let saved = [];
  const existingDirs = new Set([
    '/Users/test/.claude',
    '/Users/test/.local/share/opencode',
    '/Users/test/.gemini/antigravity',
    '/Users/test/.dsh',
    '/Users/test/Library/Application Support/Maka/workspaces/default',
  ]);
  const client = {
    async importDirectories(input) {
      if (input.kind === 'roots') {
        return { kind: 'roots', roots: [{ name: 'test', path: '/Users/test' }] };
      }
      if (existingDirs.has(input.path)) {
        return {
          kind: 'children',
          directory: { name: 'dir', path: input.path },
          children: [],
          after: null,
        };
      }
      throw new Error('agent_directory_unavailable');
    },
    async imports(input) {
      if (input.kind === 'catalog') {
        const source = saved.find((s) => s.id === input.source.id);
        return { kind: source.location.kind === 'maka02' ? 'catalog' : 'unavailable' };
      }
      return { kind: 'sources', revision, sources: saved };
    },
    async mutate(input) {
      if (input.kind === 'save_source') {
        revision += 1;
        saved = [
          ...saved,
          {
            id: 'src-' + revision,
            name: input.name,
            location: input.location,
            path: input.location.path,
          },
        ];
        return { kind: 'sources', revision, sources: saved };
      }
      if (input.kind === 'remove_source') {
        revision += 1;
        saved = saved.filter((s) => s.id !== input.id);
        return { kind: 'sources', revision, sources: saved };
      }
      return { kind: 'invalid' };
    },
  };

  const result = await probeDefaultImportSources(client, 0, () => true);
  assert.deepEqual(
    result.sources.map((s) => s.location.kind),
    ['claude_code', 'antigravity', 'deepseek_harness', 'maka02'],
  );
  assert.equal(result.sources.at(-2).name, 'DeepSeek Harness');
  assert.equal(result.sources.at(-2).location.path, '/Users/test/.dsh');
  assert.equal(result.sources.at(-1).name, 'Maka 0.2');
  assert.equal(
    result.sources.at(-1).location.path,
    '/Users/test/Library/Application Support/Maka/workspaces/default',
  );
  assert.equal(formatImportBytes(512), '512 B');
  assert.equal(formatImportBytes(15360), '15 KB');
});

const rollsBackUnreadable = (folder) => async () => {
  let revision = 0;
  let saved = [];
  let removedIds = [];
  let current = true;

  const client = {
    async importDirectories(input) {
      if (input.kind === 'roots') {
        return { kind: 'roots', roots: [{ name: 'test', path: '/Users/test' }] };
      }
      if (input.path === folder) {
        return {
          kind: 'children',
          directory: { name: 'folder', path: input.path },
          children: [],
          after: null,
        };
      }
      throw new Error('missing');
    },
    async imports(input) {
      if (input.kind === 'catalog') {
        current = false;
        return { kind: 'unavailable' };
      }
      return { kind: 'sources', revision, sources: saved };
    },
    async mutate(input) {
      if (input.kind === 'save_source') {
        revision += 1;
        saved = [
          ...saved,
          {
            id: 'src-' + revision,
            name: input.name,
            location: input.location,
            path: input.location.path,
          },
        ];
        return { kind: 'sources', revision, sources: saved };
      }
      if (input.kind === 'remove_source') {
        removedIds.push(input.id);
        revision += 1;
        saved = saved.filter((s) => s.id !== input.id);
        return { kind: 'sources', revision, sources: saved };
      }
      return { kind: 'invalid' };
    },
  };

  await probeDefaultImportSources(client, 0, () => current);
  assert.deepEqual(removedIds, ['src-1']);
  assert.equal(saved.length, 0);
};

test(
  'probeDefaultImportSources rolls back unreadable OpenCode source even if caller cancels mid-probe',
  rollsBackUnreadable('/Users/test/.local/share/opencode'),
);

test(
  'probeDefaultImportSources rolls back unreadable Maka 0.2 source even if caller cancels mid-probe',
  rollsBackUnreadable('/Users/test/Library/Application Support/Maka/workspaces/default'),
);

test('probeDefaultImportSources refreshes revision and retries on concurrent save_source changed', async () => {
  let revision = 1;
  let saved = [
    {
      id: 'src-other',
      name: 'Claude Code',
      location: { kind: 'claude_code', path: '/Users/test/.claude' },
      path: '/Users/test/.claude',
    },
  ];
  let saveAttempts = 0;

  const client = {
    async importDirectories(input) {
      if (input.kind === 'roots') {
        return { kind: 'roots', roots: [{ name: 'test', path: '/Users/test' }] };
      }
      if (input.path === '/Users/test/.claude' || input.path === '/Users/test/.codex') {
        return {
          kind: 'children',
          directory: { name: 'dir', path: input.path },
          children: [],
          after: null,
        };
      }
      throw new Error('missing');
    },
    async imports(input) {
      if (input.kind === 'sources') {
        return { kind: 'sources', revision, sources: saved };
      }
      return { kind: 'catalog', entries: [], next: null };
    },
    async mutate(input) {
      if (input.kind === 'save_source') {
        saveAttempts += 1;
        if (input.revision !== revision) {
          return { kind: 'changed' };
        }
        revision += 1;
        saved = [
          ...saved,
          {
            id: 'src-' + revision,
            name: input.name,
            location: input.location,
            path: input.location.path,
          },
        ];
        return { kind: 'sources', revision, sources: saved };
      }
      return { kind: 'invalid' };
    },
  };

  const result = await probeDefaultImportSources(client, 0, () => true);
  assert.equal(result.revision, 2);
  assert.deepEqual(
    result.sources.map((s) => s.location.kind),
    ['claude_code', 'codex'],
  );
  // First attempt for .claude hits changed (stale rev 0) -> re-reads sources -> sees .claude already present (no duplicate save);
  // then .codex saves cleanly on rev 1.
  assert.equal(saveAttempts, 2);
});

test('formatImportToolPreview unwraps serde envelopes and degrades gracefully on truncated JSON', () => {
  const callJson = formatImportToolPreview(
    'tool_call',
    'Bash\n{"kind":"json","data":{"command":"git status"}}',
  );
  assert.equal(callJson.name, 'Bash');
  assert.equal(callJson.snippet, 'Bash · {"command":"git status"}');
  assert.equal(callJson.body, 'Bash\n{\n  "command": "git status"\n}');

  const callRaw = formatImportToolPreview('tool_call', 'exec\n{"kind":"raw","data":"ls -la"}');
  assert.equal(callRaw.snippet, 'exec · ls -la');
  assert.equal(callRaw.body, 'exec\nls -la');

  const resultText = formatImportToolPreview(
    'tool_result',
    JSON.stringify({ format: 'text', value: 'On branch main\nnothing to commit' }),
  );
  assert.equal(resultText.snippet, 'On branch main nothing to commit');
  assert.equal(resultText.body, 'On branch main\nnothing to commit');

  const resultJson = formatImportToolPreview(
    'tool_result',
    '{"format":"json","value":{"ok":true,"count":3}}',
  );
  assert.equal(resultJson.snippet, '{"ok":true,"count":3}');
  assert.equal(resultJson.body, '{\n  "ok": true,\n  "count": 3\n}');

  const truncated = formatImportToolPreview('tool_result', '{"format":"text","value":"cut off');
  assert.equal(truncated.body, '{"format":"text","value":"cut off');
});

test('encodeImportSettingsPage and parseImportSettingsPage round-trip targets safely', () => {
  assert.equal(encodeImportSettingsPage(), 'imports');
  assert.deepEqual(parseImportSettingsPage('imports'), {});
  assert.equal(encodeImportSettingsPage({ section: 'sources' }), 'imports#sources');
  assert.deepEqual(parseImportSettingsPage('imports#sources'), { section: 'sources' });

  const encoded = encodeImportSettingsPage({
    cwd: 'C:\\Users\\dev\\repo',
    workspacePath: 'C:\\Users\\dev\\repo',
  });
  assert.equal(encoded.split('#')[0], 'imports');
  assert.deepEqual(parseImportSettingsPage(encoded), {
    cwd: 'C:\\Users\\dev\\repo',
    workspacePath: 'C:\\Users\\dev\\repo',
  });

  assert.equal(parseImportSettingsPage('storage'), null);
  assert.deepEqual(parseImportSettingsPage('imports#not-valid-json'), {});
  assert.equal(importToolDefaultPathHint(importToolSpec('deepseek_harness')), '~/.dsh');
  assert.equal(importToolDefaultPathHint(importToolSpec('antigravity')), '~/.gemini/antigravity');
  assert.equal(importToolDefaultPathHint(importToolSpec('open_code')), '~/.local/share/opencode');
  assert.equal(importToolDefaultPathHint(importToolSpec('maka02')), '~/…/Maka/workspaces/default');
});

test('probeDefaultImportSources incrementally discovers newly supported tools without re-adding skipped tools', async () => {
  let revision = 2;
  let saved = [
    {
      id: 'src-claude',
      name: 'Claude Code',
      location: { kind: 'claude_code', path: '/Users/test/.claude' },
      path: '/Users/test/.claude',
    },
  ];
  const probedPaths = [];

  const client = {
    async importDirectories(input) {
      if (input.kind === 'roots') {
        return { kind: 'roots', roots: [{ name: 'test', path: '/Users/test' }] };
      }
      probedPaths.push(input.path);
      if (input.path === '/Users/test/.codex' || input.path === '/Users/test/.gemini/antigravity') {
        return {
          kind: 'children',
          directory: { name: 'dir', path: input.path },
          children: [],
          after: null,
        };
      }
      throw new Error('missing');
    },
    async imports() {
      return { kind: 'sources', revision, sources: saved };
    },
    async mutate(input) {
      if (input.kind === 'save_source') {
        revision += 1;
        saved = [
          ...saved,
          {
            id: 'src-' + revision,
            name: input.name,
            location: input.location,
            path: input.location.path,
          },
        ];
        return { kind: 'sources', revision, sources: saved };
      }
      return { kind: 'invalid' };
    },
  };

  // User already has Claude Code and previously removed Codex and Claude Desktop (so both are in skipTools),
  // while Antigravity is newly added and has never been probed yet.
  const result = await probeDefaultImportSources(client, revision, () => true, {
    existingSources: saved,
    skipTools: new Set(['claude_code', 'claude_desktop', 'codex']),
  });
  assert.equal(result.probed, true);
  assert.deepEqual(
    result.sources.map((s) => s.location.kind),
    ['claude_code', 'antigravity'],
  );
  assert.deepEqual(probedPaths, [
    '/Users/test/.local/share/opencode',
    '/Users/test/.gemini/antigravity',
    '/Users/test/.dsh',
    '/Users/test/Library/Application Support/Maka/workspaces/default',
    '/Users/test/.config/Maka/workspaces/default',
  ]);

  const parsed = parseProbedImportTools(
    serializeProbedImportTools(['claude_code', 'claude_desktop', 'antigravity', 'claude_code']),
  );
  assert.deepEqual([...parsed], ['claude_code', 'claude_desktop', 'antigravity']);
  assert.deepEqual([...parseProbedImportTools('not-json')], []);
  assert.deepEqual([...parseProbedImportTools('["unknown","codex"]')], ['codex']);
});

test('probeDefaultImportSources discovers Claude Desktop alongside existing Claude Code and prefers non-empty candidate', async () => {
  let revision = 3;
  let saved = [
    {
      id: 'src-claude',
      name: 'Claude Code',
      location: { kind: 'claude_code', path: 'C:\\Users\\test\\.claude' },
      path: 'C:\\Users\\test\\.claude',
    },
  ];
  const probedPaths = [];

  const client = {
    async importDirectories(input) {
      if (input.kind === 'roots') {
        return {
          kind: 'roots',
          roots: [
            { name: 'test', path: 'C:\\Users\\test' },
            { name: 'C:', path: 'C:\\' },
            { name: 'D:', path: 'D:\\' },
          ],
        };
      }
      probedPaths.push(input.path);
      if (input.path === 'C:\\Users\\test\\AppData\\Roaming\\Claude\\local-agent-mode-sessions') {
        return {
          kind: 'children',
          directory: { name: 'local-agent-mode-sessions', path: input.path },
          children: [],
          after: null,
        };
      }
      if (input.path === 'C:\\Users\\test\\AppData\\Local\\Claude-3p\\local-agent-mode-sessions') {
        return {
          kind: 'children',
          directory: { name: 'local-agent-mode-sessions', path: input.path },
          children: [{ name: 'b6d9e5fa', path: `${input.path}\\b6d9e5fa` }],
          after: null,
        };
      }
      throw new Error('missing');
    },
    async imports() {
      return { kind: 'sources', revision, sources: saved };
    },
    async mutate(input) {
      if (input.kind === 'save_source') {
        revision += 1;
        saved = [
          ...saved,
          {
            id: 'src-' + revision,
            name: input.name,
            location: input.location,
            path: input.location.path,
          },
        ];
        return { kind: 'sources', revision, sources: saved };
      }
      return { kind: 'invalid' };
    },
  };

  // Existing users who already probed all previous tools still discover Claude Desktop once.
  const result = await probeDefaultImportSources(client, revision, () => true, {
    existingSources: saved,
    skipTools: new Set([
      'claude_code',
      'codex',
      'open_code',
      'antigravity',
      'deepseek_harness',
      'maka02',
    ]),
  });
  assert.equal(result.probed, true);
  assert.equal(result.sources.length, 2);
  assert.equal(result.sources[1].name, 'Claude Desktop');
  assert.deepEqual(result.sources[1].location, {
    kind: 'claude_code',
    path: 'C:\\Users\\test\\AppData\\Local\\Claude-3p\\local-agent-mode-sessions',
  });
  assert.deepEqual(probedPaths, [
    'C:\\Users\\test\\AppData\\Roaming\\Claude\\local-agent-mode-sessions',
    'C:\\Users\\test\\AppData\\Local\\Packages\\Claude_pzs8sxrjxfjjc\\LocalCache\\Roaming\\Claude\\local-agent-mode-sessions',
    'C:\\Users\\test\\AppData\\Local\\Claude-3p\\local-agent-mode-sessions',
  ]);

  assert.equal(inferImportProbeId(saved[0]), 'claude_code');
  assert.equal(inferImportProbeId(saved[1]), 'claude_desktop');
  assert.equal(
    inferImportProbeId({
      name: 'Custom',
      location: {
        kind: 'claude_code',
        path: '/Users/test/Library/Application Support/Claude/local-agent-mode-sessions',
      },
    }),
    'claude_desktop',
  );
  assert.equal(
    inferImportProbeId({
      name: 'Parent Win',
      location: {
        kind: 'claude_code',
        path: 'C:\\Users\\test\\AppData\\Roaming\\Claude',
      },
    }),
    'claude_desktop',
  );
  assert.equal(
    inferImportProbeId({
      name: 'Parent Linux',
      location: {
        kind: 'claude_code',
        path: '/home/test/.config/Claude-3p',
      },
    }),
    'claude_desktop',
  );
  assert.equal(
    inferImportProbeId({
      name: 'Parent MSIX',
      location: {
        kind: 'claude_code',
        path: 'C:\\Users\\test\\AppData\\Local\\Packages\\Claude_pzs8sxrjxfjjc\\LocalCache\\Roaming\\Claude',
      },
    }),
    'claude_desktop',
  );
});

test('probeDefaultImportSources discovers Windows MSIX Claude Desktop package path', async () => {
  let revision = 1;
  let saved = [
    {
      id: 'src-claude',
      name: 'Claude Code',
      location: { kind: 'claude_code', path: 'C:\\Users\\test\\.claude' },
      path: 'C:\\Users\\test\\.claude',
    },
  ];
  const msixPath =
    'C:\\Users\\test\\AppData\\Local\\Packages\\Claude_pzs8sxrjxfjjc\\LocalCache\\Roaming\\Claude\\local-agent-mode-sessions';
  const probedPaths = [];

  const client = {
    async importDirectories(input) {
      if (input.kind === 'roots') {
        return { kind: 'roots', roots: [{ name: 'test', path: 'C:\\Users\\test' }] };
      }
      probedPaths.push(input.path);
      if (input.path === msixPath) {
        return {
          kind: 'children',
          directory: { name: 'local-agent-mode-sessions', path: input.path },
          children: [{ name: 'org-1', path: `${input.path}\\org-1` }],
          after: null,
        };
      }
      throw new Error('missing');
    },
    async imports() {
      return { kind: 'sources', revision, sources: saved };
    },
    async mutate(input) {
      if (input.kind === 'save_source') {
        revision += 1;
        saved = [
          ...saved,
          {
            id: 'src-' + revision,
            name: input.name,
            location: input.location,
            path: input.location.path,
          },
        ];
        return { kind: 'sources', revision, sources: saved };
      }
      return { kind: 'invalid' };
    },
  };

  const result = await probeDefaultImportSources(client, revision, () => true, {
    existingSources: saved,
    skipTools: new Set([
      'claude_code',
      'codex',
      'open_code',
      'antigravity',
      'deepseek_harness',
      'maka02',
    ]),
  });
  assert.equal(result.probed, true);
  assert.equal(result.sources.length, 2);
  assert.equal(result.sources[1].name, 'Claude Desktop');
  assert.deepEqual(result.sources[1].location, {
    kind: 'claude_code',
    path: msixPath,
  });
  assert.deepEqual(probedPaths, [
    'C:\\Users\\test\\AppData\\Roaming\\Claude\\local-agent-mode-sessions',
    msixPath,
  ]);
  assert.equal(inferImportProbeId(result.sources[1]), 'claude_desktop');
});

test('describeImportPreviewFailure distinguishes invalid, unavailable, and detail text', () => {
  assert.deepEqual(
    describeImportPreviewFailure({
      kind: 'invalid',
      detail: '  Invalid JSONL record at line 752  ',
    }),
    {
      key: 'This conversation format is not supported or the file is damaged.',
      detail: 'Invalid JSONL record at line 752',
    },
  );
  assert.deepEqual(
    describeImportPreviewFailure({
      kind: 'unavailable',
      detail: 'Source file was not found',
    }),
    {
      key: 'This conversation source is currently unavailable.',
      detail: 'Source file was not found',
    },
  );
  assert.deepEqual(describeImportPreviewFailure({ kind: 'invalid' }), {
    key: 'This conversation format is not supported or the file is damaged.',
    detail: '',
  });
  assert.deepEqual(describeImportPreviewFailure({ kind: 'unexpected' }), {
    key: 'Could not load conversation preview.',
    detail: '',
  });
});
