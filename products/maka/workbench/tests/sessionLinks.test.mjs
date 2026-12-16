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
  accessibleLinkNames,
  aggregateSessionAssetMentions,
  attachmentProbeTarget,
  documentTargets,
  extractArtifactAttachmentMentions,
  extractDocumentAssetMentions,
  extractHistoryAttachmentMentions,
  filterSessionAssets,
  isScanEligibleHistoryRow,
  normalizeAssetTarget,
  SessionAssetIndex,
} from '../app/sessionLinksCore.ts';

function makeAnchor(overrides = {}) {
  return {
    anchorSessionId: 'parent-session',
    entryKey: 'row-1',
    rowId: 'row-1',
    sourceKey: 'key-1',
    sourceKind: 'row',
    at: 1000,
    order: 1,
    ...overrides,
  };
}

test('documentTargets extracts links and images across blocks while ignoring fenced code blocks', () => {
  const doc = {
    blocks: [
      {
        type: 'paragraph',
        content: [
          {
            type: 'link',
            url: 'https://docs.example.com/guide',
            content: [{ type: 'text', text: 'Guide' }],
          },
          { type: 'image', src: 'attachment:img_1', alt: 'Preview' },
        ],
      },
      {
        type: 'codeBlock',
        language: 'markdown',
        code: '[Ignored](https://ignored.example.com) ![Nope](attachment:ignored_1)',
      },
      {
        type: 'list',
        ordered: false,
        items: [
          {
            children: [
              {
                type: 'paragraph',
                content: [
                  {
                    type: 'link',
                    url: 'src/app.ts:42:5',
                    content: [{ type: 'code', code: 'src/app.ts:42:5' }],
                  },
                ],
              },
            ],
          },
        ],
      },
      {
        type: 'table',
        head: [[{ type: 'text', text: 'Asset' }]].map((content) => ({ content })),
        rows: [
          [
            {
              content: [
                {
                  type: 'link',
                  url: 'https://cdn.example.com/demo.mp4',
                  content: [{ type: 'text', text: 'Demo video' }],
                },
              ],
            },
          ],
          [
            {
              content: [
                {
                  type: 'link',
                  url: 'https://cdn.example.com/report.pdf',
                  content: [{ type: 'text', text: 'Q4 Report' }],
                },
              ],
            },
          ],
        ],
      },
    ],
    footnotes: [
      {
        label: '1',
        children: [
          {
            type: 'paragraph',
            content: [
              {
                type: 'link',
                url: 'https://apache.org',
                content: [{ type: 'text', text: 'Apache' }],
              },
            ],
          },
        ],
      },
    ],
  };

  const targets = documentTargets(doc);
  assert.deepEqual(targets, [
    { target: 'https://docs.example.com/guide', label: 'Guide', kind: 'Web page' },
    { target: 'attachment:img_1', label: 'Preview', kind: 'Image' },
    { target: 'src/app.ts:42:5', label: 'app.ts', kind: 'File' },
    { target: 'https://cdn.example.com/demo.mp4', label: 'Demo video', kind: 'Media' },
    { target: 'https://cdn.example.com/report.pdf', label: 'Q4 Report', kind: 'File' },
    { target: 'https://apache.org', label: 'Apache', kind: 'Web page' },
  ]);
});

test('isScanEligibleHistoryRow scans user and assistant bodies while filtering thinking, tools, citations, and hidden prompts', () => {
  assert.equal(isScanEligibleHistoryRow({ role: 'user', field: 'body' }, { botChat: false }), true);
  assert.equal(
    isScanEligibleHistoryRow({ role: 'assistant', field: 'body' }, { botChat: false }),
    true,
  );
  assert.equal(
    isScanEligibleHistoryRow(
      {
        role: 'user',
        field: 'body',
        origin: {
          kind: 'session',
          execution: { sessionId: 'peer-1', turnId: 't1', runId: 'r1' },
        },
      },
      { botChat: false },
    ),
    true,
  );

  assert.equal(
    isScanEligibleHistoryRow({ role: 'assistant', field: 'thinking' }, { botChat: false }),
    false,
  );
  assert.equal(
    isScanEligibleHistoryRow({ role: 'thinking', field: 'thinking' }, { botChat: false }),
    false,
  );
  assert.equal(
    isScanEligibleHistoryRow(
      { role: 'assistant', field: 'body', tool: { toolUseId: 't1' } },
      { botChat: false },
    ),
    false,
  );
  assert.equal(
    isScanEligibleHistoryRow(
      { role: 'assistant', field: 'body', sourceCitation: true },
      { botChat: false },
    ),
    false,
  );
  assert.equal(
    isScanEligibleHistoryRow({ role: 'system', field: 'body' }, { botChat: false }),
    false,
  );

  for (const origin of [
    { kind: 'automation', automationId: 'a1', title: 'Cron' },
    { kind: 'session_completion', sessionId: 'w1', messageId: 'm1' },
    { kind: 'goal', goalId: 'g1', objective: 'Ship' },
    { kind: 'bot_worker', sessionId: 'w2' },
    { kind: 'discovery_report', sessionId: 'w3' },
  ]) {
    assert.equal(
      isScanEligibleHistoryRow({ role: 'user', field: 'body', origin }, { botChat: false }),
      false,
      `ordinary view should hide ${origin.kind}`,
    );
    assert.equal(
      isScanEligibleHistoryRow({ role: 'user', field: 'body', origin }, { botChat: true }),
      false,
      `bot view should hide ${origin.kind}`,
    );
  }

  assert.equal(
    isScanEligibleHistoryRow({ role: 'assistant', field: 'body' }, { botChat: true }),
    false,
  );
  assert.equal(isScanEligibleHistoryRow({ role: 'user', field: 'body' }, { botChat: true }), true);
});

test('normalizeAssetTarget unifies attachments, file URLs, workspace paths, web URLs, and rejects noise', () => {
  const opts = {
    anchorSessionId: 'parent-1',
    defaultTargetSessionId: 'parent-1',
    workspacePath: '/Users/dev/repo',
  };

  const a1 = normalizeAssetTarget('attachment:att_123', opts);
  const a2 = normalizeAssetTarget('maka://runtime/attachments/att_123', opts);
  const a3 = normalizeAssetTarget('maka://session/parent-1/attachments/att_123', opts);
  assert.ok(a1 && a2 && a3);
  assert.equal(a1.key, a2.key);
  assert.equal(a2.key, a3.key);
  assert.equal(a1.openTarget, 'attachment:att_123');
  assert.equal(a1.copyTarget, 'attachment:att_123');
  assert.equal(a1.targetSessionId, 'parent-1');

  const f1 = normalizeAssetTarget('file:///Users/dev/repo/src/index.ts#L10-L20', opts);
  const f2 = normalizeAssetTarget('file://localhost/Users/dev/repo/src/index.ts', opts);
  const f3 = normalizeAssetTarget('./src/index.ts:42:8', opts);
  const f4 = normalizeAssetTarget('src/index.ts', opts);
  assert.ok(f1 && f2 && f3 && f4);
  assert.equal(f1.key, f2.key);
  assert.equal(f2.key, f3.key);
  assert.equal(f3.key, f4.key);

  const cargo = normalizeAssetTarget('Cargo.toml:15', opts);
  assert.ok(cargo);
  assert.equal(cargo.canonicalPath, 'Cargo.toml');

  const win = normalizeAssetTarget('C:\\Users\\dev\\notes.md:10', opts);
  assert.ok(win);
  assert.equal(win.canonicalPath, 'C:/Users/dev/notes.md');

  const web1 = normalizeAssetTarget('HTTPS://Example.COM/docs', opts);
  const web2 = normalizeAssetTarget('https://example.com/docs#', opts);
  assert.ok(web1 && web2);
  assert.equal(web1.key, web2.key);

  for (const noise of [
    '',
    '   ',
    '#section-heading',
    '?tab=1',
    '//cdn.example.com/script.js',
    'javascript:alert(1)',
    'javascript:1',
    'mailto:dev@example.com',
    'tel:+1234567890',
    'data:image/png;base64,AAAA',
    'maka://session/worker-1',
    'maka://session/worker-1/tool-results/evt_1',
    'archive:evt_1',
    'file://remote-host/share/a.txt',
    'src/bad\u0007path.ts',
  ]) {
    assert.equal(
      normalizeAssetTarget(noise, opts),
      null,
      `expected rejected: ${JSON.stringify(noise)}`,
    );
  }
});

test('worker resource ownership stays strictly separated from parent message anchor across deduplicated mentions', () => {
  const firstMention = extractDocumentAssetMentions(
    [{ target: 'maka://session/worker-9/attachments/chart_42', label: 'chart_42', kind: 'File' }],
    {
      actor: 'assistant',
      anchor: makeAnchor({
        anchorSessionId: 'parent-1',
        entryKey: 'row-assistant-1',
        rowId: 'row-assistant-1',
        sourceKey: 'k1',
        at: 1000,
        order: 1,
      }),
      resolveTargetSessionId: () => 'parent-1',
    },
  );

  const secondMention = extractDocumentAssetMentions(
    [{ target: 'maka://runtime/attachments/chart_42', label: 'Latency chart', kind: 'Image' }],
    {
      actor: 'user',
      anchor: makeAnchor({
        anchorSessionId: 'parent-1',
        entryKey: 'row-user-2',
        rowId: 'row-user-2',
        sourceKey: 'k2',
        at: 2000,
        order: 2,
      }),
      resolveTargetSessionId: () => 'worker-9',
    },
  );

  const aggregated = aggregateSessionAssetMentions([...firstMention, ...secondMention]);
  assert.equal(aggregated.length, 1);
  const asset = aggregated[0];

  assert.equal(asset.targetSessionId, 'worker-9');
  assert.equal(asset.sessionId, 'worker-9');
  assert.equal(asset.anchorSessionId, 'parent-1');
  assert.equal(asset.firstAnchor.anchorSessionId, 'parent-1');
  assert.equal(asset.firstAnchor.entryKey, 'row-assistant-1');
  assert.equal(asset.latestAnchor.anchorSessionId, 'parent-1');
  assert.equal(asset.latestAnchor.entryKey, 'row-user-2');

  assert.equal(asset.openTarget, 'attachment:chart_42');
  assert.equal(asset.copyTarget, 'maka://session/worker-9/attachments/chart_42');
  assert.deepEqual(attachmentProbeTarget(asset), { sessionId: 'worker-9', id: 'chart_42' });

  assert.equal(asset.occurrenceCount, 2);
  assert.deepEqual(asset.actors, ['user', 'assistant']);
  assert.equal(asset.kind, 'Image');
  assert.equal(asset.label, 'Latency chart');
});

test('attachments on history rows and bot messages are extracted and deduplicated with inline references', () => {
  const pos = { kind: 'committed', sequence: 12, index: 0 };
  const historyMentions = extractHistoryAttachmentMentions(
    [
      { name: 'design.pdf', mimeType: 'application/pdf', bytes: 2048, kind: 'document' },
      { name: 'screenshot.png', mimeType: 'image/png', bytes: 4096, kind: 'image' },
      { name: 'clip.mp4', mimeType: 'video/mp4', bytes: 8192, kind: 'video' },
    ],
    {
      targetSessionId: 'parent-1',
      position: pos,
      through: 50,
      anchor: makeAnchor({ anchorSessionId: 'parent-1', entryKey: 'row-att', at: 1500, order: 1 }),
    },
  );
  assert.equal(historyMentions.length, 3);
  assert.deepEqual(
    historyMentions.map((m) => [m.label, m.kind, m.actor]),
    [
      ['design.pdf', 'File', 'attachment'],
      ['screenshot.png', 'Image', 'attachment'],
      ['clip.mp4', 'Media', 'attachment'],
    ],
  );
  const [pdfAsset] = aggregateSessionAssetMentions(historyMentions);
  assert.equal(attachmentProbeTarget(pdfAsset), null);

  const botAnchor = makeAnchor({
    anchorSessionId: 'bot-1',
    entryKey: 'bot/turn-7',
    sourceKey: 'bot:turn-7:3:0',
    turnId: 'turn-7',
    sourceKind: 'bot',
    at: 3000,
    order: 3,
  });
  const botInline = extractDocumentAssetMentions(
    [{ target: 'attachment:art_99', label: 'art_99', kind: 'File' }],
    { actor: 'assistant', anchor: botAnchor, resolveTargetSessionId: () => 'bot-1' },
  );
  const botAtt = extractArtifactAttachmentMentions(
    [{ id: 'art_99', name: 'architecture.png', mimeType: 'image/png', bytes: 1024, kind: 'image' }],
    { targetSessionId: 'bot-1', anchor: botAnchor },
  );
  const merged = aggregateSessionAssetMentions([...botInline, ...botAtt]);
  assert.equal(merged.length, 1);
  assert.equal(merged[0].label, 'architecture.png');
  assert.equal(merged[0].kind, 'Image');
  assert.equal(merged[0].occurrenceCount, 2);
  assert.deepEqual(merged[0].actors, ['assistant', 'attachment']);
});

test('SessionAssetIndex incrementally merges new messages in O(1), updates changed rows, and enforces maxAssets cap', () => {
  const index = new SessionAssetIndex({ maxAssets: 3 });
  let extractCalls = 0;

  const msg1 = { id: 'm1' };
  const msgEmpty = { id: 'm-empty' };
  const makeLinkMention = (url, label, at, order, sourceKey) =>
    extractDocumentAssetMentions([{ target: url, label, kind: 'Web page' }], {
      actor: 'assistant',
      anchor: makeAnchor({ entryKey: sourceKey, sourceKey, at, order }),
      resolveTargetSessionId: () => 'parent-session',
    });

  assert.equal(
    index.upsertSource('row:1', msg1, () => {
      extractCalls += 1;
      return makeLinkMention('https://one.example.com', 'One', 100, 1, 'row:1');
    }),
    true,
  );
  assert.equal(
    index.upsertSource('row:1', msg1, () => {
      extractCalls += 1;
      return makeLinkMention('https://one.example.com', 'One', 100, 1, 'row:1');
    }),
    false,
  );
  assert.equal(extractCalls, 1);

  assert.equal(
    index.upsertSource('row:empty', msgEmpty, () => {
      extractCalls += 1;
      return [];
    }),
    false,
  );
  assert.equal(
    index.upsertSource('row:empty', msgEmpty, () => {
      extractCalls += 1;
      return [];
    }),
    false,
  );
  assert.equal(extractCalls, 2);

  const msg1Updated = { id: 'm1-v2' };
  assert.equal(
    index.upsertSource('row:1', msg1Updated, () =>
      makeLinkMention('https://one-updated.example.com', 'One Updated', 150, 1, 'row:1'),
    ),
    true,
  );
  assert.deepEqual(
    index.list().map((item) => item.label),
    ['One Updated'],
  );

  index.upsertSource('row:2', { id: 'm2' }, () =>
    makeLinkMention('https://two.example.com', 'Two', 200, 2, 'row:2'),
  );
  index.upsertSource('row:3', { id: 'm3' }, () =>
    makeLinkMention('https://three.example.com', 'Three', 300, 3, 'row:3'),
  );
  index.upsertSource('row:4', { id: 'm4' }, () =>
    makeLinkMention('https://four.example.com', 'Four', 400, 4, 'row:4'),
  );

  assert.equal(index.size(), 3);
  assert.deepEqual(
    index.list().map((item) => item.label),
    ['Four', 'Three', 'Two'],
  );

  assert.equal(index.removeSource('row:3'), true);
  assert.deepEqual(
    index.list().map((item) => item.label),
    ['Four', 'Two'],
  );
});

test('filterSessionAssets filters by category, multi-token query, actor, and resolved image probe kind', () => {
  const mentions = [
    ...extractDocumentAssetMentions(
      [
        { target: 'src/SessionInspector.tsx', label: 'SessionInspector.tsx', kind: 'File' },
        { target: 'https://docs.rs/tokio', label: 'Tokio docs', kind: 'Web page' },
        { target: 'attachment:img_probe', label: 'Rendered mockup', kind: 'File' },
        { target: 'recording.mp4', label: 'Bug repro', kind: 'Media' },
      ],
      {
        actor: 'assistant',
        anchor: makeAnchor({ at: 200, order: 2 }),
        resolveTargetSessionId: () => 's1',
      },
    ),
    ...extractDocumentAssetMentions([{ target: 'README.md', label: 'README.md', kind: 'File' }], {
      actor: 'user',
      anchor: makeAnchor({ entryKey: 'row-u1', sourceKey: 'u1', at: 100, order: 1 }),
      resolveTargetSessionId: () => 's1',
    }),
  ];
  const assets = aggregateSessionAssetMentions(mentions);

  const resolveKind = (asset) =>
    asset.openTarget === 'attachment:img_probe' ? 'Image' : asset.kind;

  assert.equal(filterSessionAssets(assets, { filter: 'all', query: '', resolveKind }).length, 5);
  assert.deepEqual(
    filterSessionAssets(assets, { filter: 'files', query: '', resolveKind }).map((a) => a.label),
    ['SessionInspector.tsx', 'README.md'],
  );
  assert.deepEqual(
    filterSessionAssets(assets, { filter: 'media', query: '', resolveKind }).map((a) => a.label),
    ['Rendered mockup', 'Bug repro'],
  );
  assert.deepEqual(
    filterSessionAssets(assets, { filter: 'links', query: '', resolveKind }).map((a) => a.label),
    ['Tokio docs'],
  );
  assert.deepEqual(
    filterSessionAssets(assets, { filter: 'all', query: 'user readme', resolveKind }).map(
      (a) => a.label,
    ),
    ['README.md'],
  );
  assert.deepEqual(
    filterSessionAssets(assets, { filter: 'media', query: 'mockup image', resolveKind }).map(
      (a) => a.label,
    ),
    ['Rendered mockup'],
  );
});

test('accessibleLinkNames disambiguates duplicate labels with path/host context and ordinals', () => {
  const mentions = extractDocumentAssetMentions(
    [
      { target: 'src/a/index.ts', label: 'index.ts', kind: 'File' },
      { target: 'src/b/index.ts', label: 'index.ts', kind: 'File' },
    ],
    {
      actor: 'assistant',
      anchor: makeAnchor({ at: 100, order: 1 }),
      resolveTargetSessionId: () => 's1',
    },
  );
  const assets = aggregateSessionAssetMentions(mentions);
  const names = accessibleLinkNames(assets);
  const values = [...names.values()].sort();
  assert.deepEqual(values, ['index.ts · src/a', 'index.ts · src/b']);
});

test('historyOrder deterministically orders firstAnchor and latestAnchor when older pages arrive after newer ones', () => {
  const index = new SessionAssetIndex();
  index.upsertSource('row:newer', { id: 'newer' }, () =>
    extractDocumentAssetMentions([{ target: 'src/core.ts:90', label: 'core.ts', kind: 'File' }], {
      actor: 'assistant',
      anchor: makeAnchor({
        entryKey: 'row-newer',
        sourceKey: 'row:newer',
        at: 1000,
        order: 0,
        historyOrder: { path: [10], itemIndex: 0 },
      }),
      resolveTargetSessionId: () => 's1',
    }),
  );
  index.upsertSource('row:older', { id: 'older' }, () =>
    extractDocumentAssetMentions([{ target: 'src/core.ts:12', label: 'core.ts', kind: 'File' }], {
      actor: 'user',
      anchor: makeAnchor({
        entryKey: 'row-older',
        sourceKey: 'row:older',
        at: 1000,
        order: 1,
        historyOrder: { path: [2], itemIndex: 0 },
      }),
      resolveTargetSessionId: () => 's1',
    }),
  );

  const [asset] = index.list();
  assert.equal(asset.occurrenceCount, 2);
  assert.equal(asset.firstAnchor.entryKey, 'row-older');
  assert.equal(asset.latestAnchor.entryKey, 'row-newer');
  assert.equal(asset.openTarget, 'src/core.ts:90');
  assert.deepEqual(asset.actors, ['user', 'assistant']);
});
