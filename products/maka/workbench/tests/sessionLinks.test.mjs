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
import { createBakaTranscriptCore } from '../app/bakaTranscriptCore.ts';
import {
  accessibleLinkNames,
  aggregateSessionAssetMentions,
  attachmentProbeTarget,
  buildTurnWindowBounds,
  compareAnchors,
  createDocumentTargetsCache,
  createScanPublishScheduler,
  documentTargets,
  mayContainMarkdownTarget,
  extractArtifactAttachmentMentions,
  extractDocumentAssetMentions,
  extractFoldedWorkerReportSummaries,
  extractHistoryAttachmentMentions,
  extractWorkerReportSummary,
  filterSessionAssets,
  isActiveStreamingRow,
  isAmbiguousAttachmentTarget,
  isBakaTurnReportsReady,
  isMoreCompleteCoverage,
  isPreviewableHistoryImageMime,
  isScanEligibleHistoryRow,
  normalizeAssetTarget,
  preferBakaTurnFallback,
  preferMoreCompleteRow,
  preferNewerStreamingRow,
  reportedImageSessionFromSummaries,
  resolveBakaTurnJumpTarget,
  rowTextCoverage,
  SessionAssetIndex,
  toRowCoverageSummary,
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
  assert.equal(
    isScanEligibleHistoryRow({ role: 'user', field: 'body' }, { bakaChat: false }),
    true,
  );
  assert.equal(
    isScanEligibleHistoryRow({ role: 'assistant', field: 'body' }, { bakaChat: false }),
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
      { bakaChat: false },
    ),
    true,
  );

  assert.equal(
    isScanEligibleHistoryRow({ role: 'assistant', field: 'thinking' }, { bakaChat: false }),
    false,
  );
  assert.equal(
    isScanEligibleHistoryRow({ role: 'thinking', field: 'thinking' }, { bakaChat: false }),
    false,
  );
  assert.equal(
    isScanEligibleHistoryRow(
      { role: 'assistant', field: 'body', tool: { toolUseId: 't1' } },
      { bakaChat: false },
    ),
    false,
  );
  assert.equal(
    isScanEligibleHistoryRow(
      { role: 'assistant', field: 'body', sourceCitation: true },
      { bakaChat: false },
    ),
    false,
  );
  assert.equal(
    isScanEligibleHistoryRow({ role: 'system', field: 'body' }, { bakaChat: false }),
    false,
  );

  for (const origin of [
    { kind: 'automation', automationId: 'a1', title: 'Cron' },
    { kind: 'session_completion', sessionId: 'w1', messageId: 'm1' },
    { kind: 'goal', goalId: 'g1', objective: 'Ship' },
    { kind: 'baka_worker', sessionId: 'w2' },
    { kind: 'discovery_report', sessionId: 'w3' },
  ]) {
    assert.equal(
      isScanEligibleHistoryRow({ role: 'user', field: 'body', origin }, { bakaChat: false }),
      false,
      `ordinary view should hide ${origin.kind}`,
    );
    assert.equal(
      isScanEligibleHistoryRow({ role: 'user', field: 'body', origin }, { bakaChat: true }),
      false,
      `baka view should hide ${origin.kind}`,
    );
  }

  assert.equal(
    isScanEligibleHistoryRow({ role: 'assistant', field: 'body' }, { bakaChat: true }),
    false,
  );
  assert.equal(isScanEligibleHistoryRow({ role: 'user', field: 'body' }, { bakaChat: true }), true);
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

test('attachments on history rows and baka messages are extracted and deduplicated with inline references', () => {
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

  const bakaAnchor = makeAnchor({
    anchorSessionId: 'baka-1',
    entryKey: 'baka/turn-7',
    sourceKey: 'baka:turn-7:3:0',
    turnId: 'turn-7',
    sourceKind: 'baka',
    at: 3000,
    order: 3,
  });
  const bakaInline = extractDocumentAssetMentions(
    [{ target: 'attachment:art_99', label: 'art_99', kind: 'File' }],
    { actor: 'assistant', anchor: bakaAnchor, resolveTargetSessionId: () => 'baka-1' },
  );
  const bakaAtt = extractArtifactAttachmentMentions(
    [{ id: 'art_99', name: 'architecture.png', mimeType: 'image/png', bytes: 1024, kind: 'image' }],
    { targetSessionId: 'baka-1', anchor: bakaAnchor },
  );
  const merged = aggregateSessionAssetMentions([...bakaInline, ...bakaAtt]);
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
    ['Four', 'Two', 'One Updated'],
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
    filterSessionAssets(assets, {
      filter: 'all',
      query: '   ',
      resolveKind: () => assert.fail('An unfiltered list must not depend on attachment kinds'),
    }),
    assets,
  );
  assert.deepEqual(
    filterSessionAssets(assets, { filter: 'all', query: 'image', resolveKind }).map((a) => a.label),
    ['Rendered mockup'],
  );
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

test('isScanEligibleHistoryRow skips work rows and isActiveStreamingRow detects in-flight assistant rows', () => {
  assert.equal(
    isScanEligibleHistoryRow(
      { role: 'assistant', field: 'body', work: { kinds: ['tool'] } },
      { bakaChat: false },
    ),
    false,
  );
  assert.equal(
    isActiveStreamingRow(
      {
        role: 'assistant',
        position: { kind: 'live', sequence: 10, index: 0 },
        turnId: 'turn-1',
        closedAt: null,
      },
      'turn-1',
    ),
    true,
  );
  assert.equal(
    isActiveStreamingRow(
      {
        role: 'assistant',
        position: { kind: 'live', sequence: 10, index: 0 },
        turnId: 'turn-1',
        closedAt: 12345,
      },
      'turn-1',
    ),
    false,
  );
  assert.equal(
    isActiveStreamingRow(
      {
        role: 'assistant',
        position: { kind: 'live', sequence: 10, index: 0 },
        turnId: 'turn-1',
        finalOutput: true,
      },
      'turn-1',
    ),
    false,
  );
  assert.equal(
    isActiveStreamingRow(
      {
        role: 'assistant',
        position: { kind: 'live', sequence: 10, index: 0 },
        turnId: 'turn-1',
      },
      'turn-2',
    ),
    false,
  );
});

test('rowTextCoverage blocks headless tail fragments and preferMoreCompleteRow favors complete rows', () => {
  const headlessTail = {
    text: '[Leaked](https://code.example.com)\n```',
    fragments: [{ offset: 120, text: '[Leaked](https://code.example.com)\n```' }],
    totalBytes: 200,
  };
  const tailCov = rowTextCoverage(headlessTail);
  assert.equal(tailCov.hasPrefix, false);
  assert.equal(tailCov.complete, false);
  assert.equal(tailCov.prefixText, '');

  const gapped = {
    text: 'head-tail',
    fragments: [
      { offset: 0, text: 'head' },
      { offset: 50, text: 'tail' },
    ],
    totalBytes: 60,
  };
  const gappedCov = rowTextCoverage(gapped);
  assert.equal(gappedCov.hasPrefix, true);
  assert.equal(gappedCov.complete, false);
  assert.equal(gappedCov.prefixText, 'head');

  const completeText = '```md\n[Ignored](https://code.example.com)\n```';
  const complete = {
    text: completeText,
    fragments: [{ offset: 0, text: completeText }],
    totalBytes: Buffer.byteLength(completeText, 'utf8'),
  };
  const completeCov = rowTextCoverage(complete);
  assert.equal(completeCov.hasPrefix, true);
  assert.equal(completeCov.complete, true);

  assert.equal(preferMoreCompleteRow(headlessTail, gapped), gapped);
  assert.equal(preferMoreCompleteRow(gapped, complete), complete);
  assert.equal(preferMoreCompleteRow(complete, headlessTail), complete);
});

test('normalizeAssetTarget unifies Windows file:///C:/ URLs and :line-endLine ranges', () => {
  const winOpts = {
    anchorSessionId: 's1',
    defaultTargetSessionId: 's1',
    workspacePath: 'C:\\repo',
  };
  const a = normalizeAssetTarget('file:///C:/repo/src/app.ts:10-20', winOpts);
  const b = normalizeAssetTarget('file://LOCALHOST/c%3A/repo/src/app.ts#L5', winOpts);
  const c = normalizeAssetTarget('C:\\repo\\src\\app.ts:10:2-20:8', winOpts);
  const d = normalizeAssetTarget('src/app.ts:10-20', winOpts);
  assert.ok(a && b && c && d);
  assert.equal(a.canonicalPath, 'src/app.ts');
  assert.equal(a.key, b.key);
  assert.equal(b.key, c.key);
  assert.equal(c.key, d.key);

  const readmeRange = normalizeAssetTarget('README.md:10-20', winOpts);
  const makefileRange = normalizeAssetTarget('Makefile:1-5', winOpts);
  assert.ok(readmeRange && makefileRange);
  assert.equal(readmeRange.canonicalPath, 'README.md');
  assert.equal(makefileRange.canonicalPath, 'Makefile');

  assert.equal(normalizeAssetTarget('javascript:1-2', winOpts), null);
  assert.equal(normalizeAssetTarget('tel:123-456', winOpts), null);
});

test('SessionAssetIndex clear resets emptyRefs, force re-extracts without breaking ref cache, and older out-of-window adds do not thrash', () => {
  const index = new SessionAssetIndex({ maxAssets: 2 });
  const emptyMsg = { id: 'reused-empty' };
  let calls = 0;

  assert.equal(
    index.upsertSource('row:e', emptyMsg, () => {
      calls += 1;
      return [];
    }),
    false,
  );
  assert.equal(
    index.upsertSource('row:e', emptyMsg, () => {
      calls += 1;
      return [];
    }),
    false,
  );
  assert.equal(calls, 1);

  index.clear();
  assert.equal(
    index.upsertSource('row:e', emptyMsg, () => {
      calls += 1;
      return extractDocumentAssetMentions(
        [{ target: 'https://after-clear.example.com', label: 'Recovered', kind: 'Web page' }],
        {
          actor: 'assistant',
          anchor: makeAnchor({ at: 500, order: 5, entryKey: 'row:e', sourceKey: 'row:e' }),
          resolveTargetSessionId: () => 's1',
        },
      );
    }),
    true,
  );
  assert.equal(calls, 2);

  const bakaMsg = { id: 'baka-msg' };
  let owner = 'baka-1';
  let bakaCalls = 0;
  const extractBaka = () => {
    bakaCalls += 1;
    return extractDocumentAssetMentions(
      [{ target: 'attachment:img_7', label: 'Chart', kind: 'Image' }],
      {
        actor: 'assistant',
        anchor: makeAnchor({
          at: 600,
          order: 6,
          entryKey: 'baka/t1',
          sourceKey: 'baka:t1:1:0',
          sourceKind: 'baka',
        }),
        resolveTargetSessionId: () => owner,
      },
    );
  };
  assert.equal(index.upsertSource('baka:t1:1:0', bakaMsg, extractBaka), true);
  assert.equal(index.list()[0].targetSessionId, 'baka-1');

  owner = 'worker-7';
  assert.equal(index.upsertSource('baka:t1:1:0', bakaMsg, extractBaka, { force: true }), true);
  assert.equal(index.list()[0].targetSessionId, 'worker-7');
  assert.equal(index.list()[0].anchorSessionId, 'parent-session');
  assert.equal(index.upsertSource('baka:t1:1:0', bakaMsg, extractBaka), false);
  assert.equal(bakaCalls, 2);

  for (let i = 1; i <= 6; i++) {
    const changed = index.upsertSource(`row:old-${i}`, { id: `old-${i}` }, () =>
      extractDocumentAssetMentions(
        [{ target: `https://old-${i}.example.com`, label: `Old ${i}`, kind: 'Web page' }],
        {
          actor: 'user',
          anchor: makeAnchor({
            at: i * 10,
            order: i,
            entryKey: `old-${i}`,
            sourceKey: `row:old-${i}`,
          }),
          resolveTargetSessionId: () => 's1',
        },
      ),
    );
    assert.equal(changed, false);
  }
  assert.equal(index.size(), 2);
  assert.equal(index.storedSize(), 8);

  assert.equal(index.removeSource('baka:t1:1:0'), true);
  assert.deepEqual(
    index.list().map((item) => item.label),
    ['Recovered', 'Old 6'],
  );
});

test('SessionAssetIndex preserves occurrenceCount, firstAnchor, and full recovery across 1000+ assets matching full rebuild', () => {
  const index = new SessionAssetIndex({ maxAssets: 5 });
  const activeMentionsBySource = new Map();

  const put = (sourceKey, mentions) => {
    activeMentionsBySource.set(sourceKey, mentions);
    return index.upsertSource(sourceKey, { sourceKey }, () => mentions);
  };
  const del = (sourceKey) => {
    activeMentionsBySource.delete(sourceKey);
    return index.removeSource(sourceKey);
  };
  const expectedTop = () =>
    aggregateSessionAssetMentions([...activeMentionsBySource.values()].flat(), { maxAssets: 5 });

  put(
    'row:origin-a',
    extractDocumentAssetMentions(
      [{ target: 'https://origin-a.example.com', label: 'Origin A', kind: 'Web page' }],
      {
        actor: 'user',
        anchor: makeAnchor({ entryKey: 'origin-a', sourceKey: 'row:origin-a', at: 10, order: 1 }),
        resolveTargetSessionId: () => 's1',
      },
    ),
  );

  const burstMentions = [];
  for (let i = 1; i <= 1005; i++) {
    burstMentions.push(
      ...extractDocumentAssetMentions(
        [{ target: `https://burst-${i}.example.com`, label: `Burst ${i}`, kind: 'Web page' }],
        {
          actor: 'assistant',
          anchor: makeAnchor({
            entryKey: 'burst-source',
            sourceKey: 'row:burst',
            at: 1000 + i,
            order: 1000 + i,
          }),
          resolveTargetSessionId: () => 's1',
        },
      ),
    );
  }
  assert.equal(put('row:burst', burstMentions), true);
  assert.deepEqual(index.list(), expectedTop());

  assert.equal(
    put(
      'row:remention-a',
      extractDocumentAssetMentions(
        [{ target: 'https://origin-a.example.com', label: 'Origin A', kind: 'Web page' }],
        {
          actor: 'assistant',
          anchor: makeAnchor({
            entryKey: 'remention-a',
            sourceKey: 'row:remention-a',
            at: 5000,
            order: 5000,
          }),
          resolveTargetSessionId: () => 's1',
        },
      ),
    ),
    true,
  );
  const topA = index.list()[0];
  assert.equal(topA.label, 'Origin A');
  assert.equal(topA.occurrenceCount, 2);
  assert.equal(topA.firstAnchor.entryKey, 'origin-a');
  assert.equal(topA.latestAnchor.entryKey, 'remention-a');
  assert.deepEqual(topA.actors, ['user', 'assistant']);
  assert.deepEqual(index.list(), expectedTop());

  assert.equal(del('row:remention-a'), true);
  assert.equal(del('row:burst'), true);
  assert.deepEqual(index.list(), expectedTop());
  assert.equal(index.size(), 1);
  assert.equal(index.list()[0].label, 'Origin A');
  assert.equal(index.list()[0].occurrenceCount, 1);
});

test('normalizeAssetTarget emits Host-compatible openTarget while preserving copyTarget and rejecting illegal schemes and decoded control chars', () => {
  const posixOpts = {
    anchorSessionId: 's1',
    defaultTargetSessionId: 's1',
    workspacePath: '/Users/dev/repo',
  };
  const winOpts = {
    anchorSessionId: 's1',
    defaultTargetSessionId: 's1',
    workspacePath: 'C:\\repo',
  };

  const readme = normalizeAssetTarget('README.md:10-20', posixOpts);
  assert.ok(readme);
  assert.equal(readme.openTarget, 'README.md#L10-L20');
  assert.equal(readme.copyTarget, 'README.md:10-20');

  const srcRange = normalizeAssetTarget('src/app.ts:10:2-20:8', posixOpts);
  assert.ok(srcRange);
  assert.equal(srcRange.openTarget, 'src/app.ts#L10C2-L20');
  assert.equal(srcRange.copyTarget, 'src/app.ts:10:2-20:8');

  const posixLocalhost = normalizeAssetTarget(
    'file://LOCALHOST/Users/dev/repo/src/app.ts:10-20',
    posixOpts,
  );
  assert.ok(posixLocalhost);
  assert.equal(posixLocalhost.openTarget, 'file://localhost/Users/dev/repo/src/app.ts#L10-L20');
  assert.equal(posixLocalhost.copyTarget, 'file://LOCALHOST/Users/dev/repo/src/app.ts:10-20');

  const winLocalhost = normalizeAssetTarget('file://LOCALHOST/c%3A/repo/src/app.ts:10-20', winOpts);
  assert.ok(winLocalhost);
  assert.equal(winLocalhost.openTarget, 'C:/repo/src/app.ts#L10-L20');
  assert.equal(winLocalhost.copyTarget, 'file://LOCALHOST/c%3A/repo/src/app.ts:10-20');

  for (const forbidden of [
    'Javascript:1',
    'JAVASCRIPT:alert(1)',
    'TEL:123',
    'Mailto:dev@example.com',
    'CustomScheme:123',
    'x://server/path',
    'X://server/path',
    'file:///tmp/%00',
    'file:///tmp/bad%0Aname.txt',
    'src/bad%1b.ts',
    'C:/repo/%00foo.ts',
  ]) {
    assert.equal(
      normalizeAssetTarget(forbidden, posixOpts),
      null,
      `expected rejected: ${JSON.stringify(forbidden)}`,
    );
  }
});

test('isBakaTurnReportsReady prevents misattribution when window starts at beginning with unloaded tail', () => {
  assert.equal(
    isBakaTurnReportsReady({
      turn: 'turn-80',
      olderScanComplete: false,
      windowBefore: null,
      windowAfter: { offset: 500 },
      knownHasTurn: false,
      knownOrderedTurns: ['turn-1', 'turn-2', 'turn-3'],
    }),
    false,
  );
  assert.equal(
    isBakaTurnReportsReady({
      turn: 'turn-3',
      olderScanComplete: false,
      windowBefore: null,
      windowAfter: { offset: 500 },
      knownHasTurn: true,
      knownOrderedTurns: ['turn-1', 'turn-2', 'turn-3'],
    }),
    false,
  );
  assert.equal(
    isBakaTurnReportsReady({
      turn: 'turn-1',
      olderScanComplete: false,
      windowBefore: null,
      windowAfter: { offset: 500 },
      knownHasTurn: true,
      knownOrderedTurns: ['turn-1', 'turn-2', 'turn-3'],
    }),
    true,
  );
  assert.equal(
    isBakaTurnReportsReady({
      turn: 'turn-80',
      olderScanComplete: false,
      windowBefore: null,
      windowAfter: null,
      knownHasTurn: false,
      knownOrderedTurns: ['turn-1'],
    }),
    true,
  );
  assert.equal(
    isBakaTurnReportsReady({
      turn: 'turn-80',
      olderScanComplete: true,
      windowBefore: { offset: 10 },
      windowAfter: { offset: 500 },
      knownHasTurn: false,
      knownOrderedTurns: [],
    }),
    true,
  );
});

test('isPreviewableHistoryImageMime allows only Host-supported raster MIME types and excludes SVG', () => {
  for (const mime of [
    'image/png',
    'image/jpeg',
    'image/gif',
    'image/webp',
    'image/avif',
    'IMAGE/PNG',
  ]) {
    assert.equal(isPreviewableHistoryImageMime(mime), true);
  }
  for (const mime of [
    'image/svg+xml',
    'image/bmp',
    'image/tiff',
    'image/heic',
    'application/pdf',
    '',
  ]) {
    assert.equal(isPreviewableHistoryImageMime(mime), false);
  }
});

test('preferMoreCompleteRow is symmetric and breaks equal-coverage ties by metadata freshness', () => {
  const truncated = {
    text: 'tail',
    fragments: [{ offset: 40, text: 'tail' }],
    totalBytes: 80,
    finalOutput: true,
    metadataThrough: 200,
  };
  const completeOld = {
    text: 'full-body',
    fragments: [{ offset: 0, text: 'full-body' }],
    totalBytes: 9,
    finalOutput: false,
    metadataThrough: 100,
  };
  const completeFinal = {
    text: 'full-body',
    fragments: [{ offset: 0, text: 'full-body' }],
    totalBytes: 9,
    finalOutput: true,
    metadataThrough: 100,
  };
  const completeNewer = {
    text: 'full-body',
    fragments: [{ offset: 0, text: 'full-body' }],
    totalBytes: 9,
    finalOutput: true,
    metadataThrough: 150,
  };

  assert.equal(preferMoreCompleteRow(truncated, completeOld), completeOld);
  assert.equal(preferMoreCompleteRow(completeOld, truncated), completeOld);
  assert.equal(preferMoreCompleteRow(completeOld, completeFinal), completeFinal);
  assert.equal(preferMoreCompleteRow(completeFinal, completeOld), completeFinal);
  assert.equal(preferMoreCompleteRow(completeFinal, completeNewer), completeNewer);
  assert.equal(preferMoreCompleteRow(completeNewer, completeFinal), completeNewer);
});

test('resolveBakaTurnJumpTarget resolves >64-turn un-landmarked baka turns via scanned fallback position', () => {
  const fallbackPos = {
    position: { kind: 'committed', sequence: 800, index: 0 },
    through: 1200,
    field: 'body',
  };
  const unlandmarked = resolveBakaTurnJumpTarget({
    anchor: makeAnchor({
      entryKey: 'baka/turn-80',
      turnId: 'turn-80',
      sourceKind: 'baka',
    }),
    loadedEntryKeys: ['baka/turn-100', 'baka/turn-101'],
    hasLandmark: false,
    turnFallback: fallbackPos,
    defaultThrough: 1500,
  });
  assert.deepEqual(unlandmarked, {
    kind: 'fallback',
    turnId: 'turn-80',
    entryKey: 'baka/turn-80',
    fallback: fallbackPos,
  });

  const landmarked = resolveBakaTurnJumpTarget({
    anchor: makeAnchor({
      entryKey: 'baka/turn-40',
      turnId: 'turn-40',
      sourceKind: 'baka',
    }),
    loadedEntryKeys: ['baka/turn-100'],
    hasLandmark: true,
    turnFallback: fallbackPos,
    defaultThrough: 1500,
  });
  assert.deepEqual(landmarked, {
    kind: 'landmark',
    turnId: 'turn-40',
    entryKey: 'baka/turn-40',
  });

  const loaded = resolveBakaTurnJumpTarget({
    anchor: makeAnchor({
      entryKey: 'baka/turn-100',
      turnId: 'turn-100',
      sourceKind: 'baka',
    }),
    loadedEntryKeys: ['baka/turn-100'],
    hasLandmark: false,
    defaultThrough: 1500,
  });
  assert.deepEqual(loaded, { kind: 'loaded', entryKey: 'baka/turn-100' });

  const thinkingFallback = {
    position: { kind: 'committed', sequence: 810, index: 1 },
    through: 1200,
    field: 'thinking',
  };
  const thinkingOnly = resolveBakaTurnJumpTarget({
    anchor: makeAnchor({
      entryKey: 'baka/turn-81',
      turnId: 'turn-81',
      sourceKind: 'baka',
      position: thinkingFallback.position,
      positionField: 'thinking',
      through: 1200,
    }),
    loadedEntryKeys: [],
    hasLandmark: false,
    turnFallback: thinkingFallback,
    defaultThrough: 1500,
  });
  assert.deepEqual(thinkingOnly, {
    kind: 'fallback',
    turnId: 'turn-81',
    entryKey: 'baka/turn-81',
    fallback: thinkingFallback,
  });

  const upgradedToBody = resolveBakaTurnJumpTarget({
    anchor: makeAnchor({
      entryKey: 'baka/turn-81',
      turnId: 'turn-81',
      sourceKind: 'baka',
      position: thinkingFallback.position,
      positionField: 'thinking',
      through: 1200,
    }),
    loadedEntryKeys: [],
    hasLandmark: false,
    turnFallback: fallbackPos,
    defaultThrough: 1500,
  });
  assert.deepEqual(upgradedToBody, {
    kind: 'fallback',
    turnId: 'turn-81',
    entryKey: 'baka/turn-81',
    fallback: fallbackPos,
  });
});

test('SessionAssetIndex uses deterministic total order on tied anchors and reuses objects when force re-extract produces identical results', () => {
  const index = new SessionAssetIndex({ maxAssets: 2 });
  const sharedAnchor = makeAnchor({ at: 500, order: 1, entryKey: 'row-tie', sourceKey: 'row:tie' });

  const mentionsZ = extractDocumentAssetMentions(
    [{ target: 'https://z.example.com', label: 'Z', kind: 'Web page' }],
    { actor: 'assistant', anchor: sharedAnchor, resolveTargetSessionId: () => 's1' },
  );
  const mentionsA = extractDocumentAssetMentions(
    [{ target: 'https://a.example.com', label: 'A', kind: 'Web page' }],
    { actor: 'assistant', anchor: sharedAnchor, resolveTargetSessionId: () => 's1' },
  );
  const mentionsM = extractDocumentAssetMentions(
    [{ target: 'https://m.example.com', label: 'M', kind: 'Web page' }],
    { actor: 'assistant', anchor: sharedAnchor, resolveTargetSessionId: () => 's1' },
  );

  index.upsertSource('row:z', { id: 'z' }, () => mentionsZ);
  index.upsertSource('row:a', { id: 'a' }, () => mentionsA);
  index.upsertSource('row:m', { id: 'm' }, () => mentionsM);

  const rebuiltAll = aggregateSessionAssetMentions([...mentionsZ, ...mentionsA, ...mentionsM], {
    maxAssets: 2,
  });
  assert.deepEqual(index.list(), rebuiltAll);
  assert.deepEqual(
    index.list().map((item) => item.label),
    ['A', 'M'],
  );

  const beforeList = index.list();
  const beforeItem = beforeList[0];
  const refA = { id: 'a-same' };
  assert.equal(
    index.upsertSource('row:a', refA, () => mentionsA, { force: true }),
    false,
  );
  assert.equal(index.list(), beforeList);
  assert.equal(index.list()[0], beforeItem);

  assert.equal(index.removeSource('row:a'), true);
  const rebuiltAfterDelete = aggregateSessionAssetMentions([...mentionsZ, ...mentionsM], {
    maxAssets: 2,
  });
  assert.deepEqual(index.list(), rebuiltAfterDelete);
  assert.deepEqual(
    index.list().map((item) => item.label),
    ['M', 'Z'],
  );
});

test('normalizeAssetTarget rejects encoded control bytes while preserving literal percent and converts lowercase makefile:line', () => {
  const opts = {
    anchorSessionId: 's1',
    defaultTargetSessionId: 's1',
    workspacePath: '/Users/dev/repo',
  };

  for (const invalid of ['file:///tmp/%00%FF', 'docs/%00%GG', 'docs/%1B%ff']) {
    assert.equal(
      normalizeAssetTarget(invalid, opts),
      null,
      `expected rejected: ${JSON.stringify(invalid)}`,
    );
  }

  const literalPercent = normalizeAssetTarget('reports/q4_100%.pdf', opts);
  assert.ok(literalPercent);
  assert.equal(literalPercent.canonicalPath, 'reports/q4_100%.pdf');

  const mkLine = normalizeAssetTarget('makefile:10', opts);
  assert.ok(mkLine);
  assert.equal(mkLine.openTarget, 'makefile#L10');
  assert.equal(mkLine.copyTarget, 'makefile:10');

  const mkLineCol = normalizeAssetTarget('makefile:10:2', opts);
  assert.ok(mkLineCol);
  assert.equal(mkLineCol.openTarget, 'makefile#L10C2');
  assert.equal(mkLineCol.copyTarget, 'makefile:10:2');
});

test('compareAnchors satisfies strict weak ordering across all 24 permutations of mixed historyOrder anchors and matches full rebuild', () => {
  const anchors = [
    makeAnchor({
      entryKey: 'row-a',
      sourceKey: 'row:a',
      at: 1000,
      order: 1,
      historyOrder: { path: [10], itemIndex: 0 },
    }),
    makeAnchor({
      entryKey: 'row-b',
      sourceKey: 'row:b',
      at: 1000,
      order: 5,
      historyOrder: { path: [2], itemIndex: 0 },
    }),
    makeAnchor({
      entryKey: 'baka/turn-c',
      sourceKey: 'baka:c:1:0',
      sourceKind: 'baka',
      at: 1000,
      order: 3,
    }),
    makeAnchor({
      entryKey: 'baka/turn-d',
      sourceKey: 'baka:d:1:0',
      sourceKind: 'baka',
      at: 1000,
      order: 2,
    }),
  ];

  for (const a of anchors) {
    assert.equal(compareAnchors(a, a), 0);
    for (const b of anchors) {
      assert.equal(Math.sign(compareAnchors(a, b)) + Math.sign(compareAnchors(b, a)), 0);
      for (const c of anchors) {
        if (compareAnchors(a, b) <= 0 && compareAnchors(b, c) <= 0) {
          assert.ok(compareAnchors(a, c) <= 0);
        }
      }
    }
  }

  const entries = anchors.map((anchor, idx) => ({
    sourceKey: anchor.sourceKey,
    mentions: extractDocumentAssetMentions(
      [{ target: `https://perm-${idx}.example.com`, label: `Perm ${idx}`, kind: 'Web page' }],
      { actor: 'assistant', anchor, resolveTargetSessionId: () => 's1' },
    ),
  }));
  const expected = aggregateSessionAssetMentions(
    entries.flatMap((entry) => entry.mentions),
    { maxAssets: 3 },
  );

  function permute(arr) {
    if (arr.length <= 1) return [arr];
    const out = [];
    for (let i = 0; i < arr.length; i++) {
      const rest = [...arr.slice(0, i), ...arr.slice(i + 1)];
      for (const tail of permute(rest)) out.push([arr[i], ...tail]);
    }
    return out;
  }

  const allPerms = permute(entries);
  assert.equal(allPerms.length, 24);
  for (const perm of allPerms) {
    const idx = new SessionAssetIndex({ maxAssets: 3 });
    for (const item of perm) {
      idx.upsertSource(item.sourceKey, { key: item.sourceKey }, () => item.mentions);
    }
    assert.deepEqual(idx.list(), expected);
  }
});

test('buildTurnWindowBounds provides O(1) turn coverage checks, preferNewerStreamingRow prevents regression, and preferBakaTurnFallback favors body then higher through', () => {
  const bounds = buildTurnWindowBounds([undefined, 't1', 't1', 't2', 't3']);
  assert.equal(bounds.length, 5);
  assert.equal(bounds.firstDefinedIdx, 1);
  assert.equal(bounds.lastDefinedIdx, 4);
  assert.deepEqual(bounds.turns.get('t1'), { first: 1, last: 2 });

  assert.equal(
    isBakaTurnReportsReady({
      turn: 't1',
      olderScanComplete: false,
      windowBefore: { offset: 1 },
      windowAfter: { offset: 9 },
      knownHasTurn: true,
      turnBounds: bounds,
    }),
    false,
  );
  assert.equal(
    isBakaTurnReportsReady({
      turn: 't2',
      olderScanComplete: false,
      windowBefore: { offset: 1 },
      windowAfter: { offset: 9 },
      knownHasTurn: true,
      turnBounds: bounds,
    }),
    true,
  );
  assert.equal(
    isBakaTurnReportsReady({
      turn: 't3',
      olderScanComplete: false,
      windowBefore: null,
      windowAfter: { offset: 9 },
      knownHasTurn: true,
      turnBounds: bounds,
    }),
    false,
  );

  const newerPending = {
    metadataThrough: 200,
    totalBytes: 512,
    text: 'full prefix streaming body',
    fragments: [{ offset: 0, text: 'full prefix streaming body' }],
  };
  const staleWindow = {
    metadataThrough: 150,
    totalBytes: 100,
    text: 'older',
    fragments: [{ offset: 0, text: 'older' }],
  };
  const sameVersionTailSlice = {
    metadataThrough: 200,
    totalBytes: 512,
    text: 'tail slice only',
    fragments: [{ offset: 256, text: 'tail slice only' }],
  };
  const sameVersionShorterPrefix = {
    metadataThrough: 200,
    totalBytes: 512,
    text: 'short',
    fragments: [{ offset: 0, text: 'short' }],
  };
  assert.equal(preferNewerStreamingRow(newerPending, staleWindow), newerPending);
  assert.equal(preferNewerStreamingRow(staleWindow, newerPending), newerPending);
  assert.equal(preferNewerStreamingRow(newerPending, sameVersionTailSlice), newerPending);
  assert.equal(preferNewerStreamingRow(sameVersionTailSlice, newerPending), newerPending);
  assert.equal(preferNewerStreamingRow(newerPending, sameVersionShorterPrefix), newerPending);
  assert.equal(preferNewerStreamingRow(sameVersionShorterPrefix, newerPending), newerPending);

  const thinkingNew = {
    position: { kind: 'committed', sequence: 10, index: 0 },
    through: 900,
    field: 'thinking',
  };
  const bodyOld = {
    position: { kind: 'committed', sequence: 10, index: 1 },
    through: 400,
    field: 'body',
  };
  const bodyNew = {
    position: { kind: 'committed', sequence: 10, index: 1 },
    through: 700,
    field: 'body',
  };
  assert.equal(preferBakaTurnFallback(thinkingNew, bodyOld), bodyOld);
  assert.equal(preferBakaTurnFallback(bodyOld, thinkingNew), bodyOld);
  assert.equal(preferBakaTurnFallback(bodyOld, bodyNew), bodyNew);
  assert.equal(preferBakaTurnFallback(bodyNew, bodyOld), bodyNew);

  const resolved = resolveBakaTurnJumpTarget({
    anchor: makeAnchor({
      entryKey: 'baka/t10',
      turnId: 't10',
      sourceKind: 'baka',
      position: bodyOld.position,
      positionField: 'body',
      through: bodyOld.through,
    }),
    loadedEntryKeys: [],
    hasLandmark: false,
    turnFallback: bodyNew,
    defaultThrough: 100,
  });
  assert.deepEqual(resolved, {
    kind: 'fallback',
    turnId: 't10',
    entryKey: 'baka/t10',
    fallback: bodyNew,
  });
});

test('createDocumentTargetsCache enforces total char budget and skips caching oversized entries', () => {
  let parseCount = 0;
  const parse = (source) => {
    parseCount += 1;
    return {
      blocks: [
        {
          type: 'paragraph',
          content: [
            {
              type: 'link',
              url: source.slice(4, -1),
              content: [{ type: 'text', text: 'item' }],
            },
          ],
        },
      ],
    };
  };
  const cache = createDocumentTargetsCache({ maxEntries: 10, maxChars: 60, maxEntryChars: 35 });

  const a = '[a](file:///111111111111111)';
  const b = '[b](file:///222222222222222)';
  const c = '[c](file:///333333333333333)';
  const huge = '[h](file:///' + 'x'.repeat(50) + ')';

  cache.get(a, parse);
  cache.get(a, parse);
  assert.equal(parseCount, 1);

  cache.get(b, parse);
  cache.get(a, parse);
  assert.equal(parseCount, 2);

  cache.get(c, parse);
  assert.equal(parseCount, 3);
  cache.get(a, parse);
  assert.equal(parseCount, 3);
  cache.get(b, parse);
  assert.equal(parseCount, 4);

  cache.get(huge, parse);
  cache.get(huge, parse);
  assert.equal(parseCount, 6);
});

test('skipAmbiguousAttachments defers direct attachments while keeping explicit worker and web links', () => {
  assert.equal(isAmbiguousAttachmentTarget('attachment:a1'), true);
  assert.equal(isAmbiguousAttachmentTarget('maka://runtime/attachments/a1'), true);
  assert.equal(isAmbiguousAttachmentTarget('maka://session/worker-2/attachments/a1'), false);

  const mentions = extractDocumentAssetMentions(
    [
      { target: 'attachment:ambiguous_1', label: 'Wait for report', kind: 'File' },
      { target: 'maka://runtime/attachments/ambiguous_2', label: 'Wait too', kind: 'Image' },
      {
        target: 'maka://session/worker-2/attachments/explicit_1',
        label: 'Known worker',
        kind: 'Image',
      },
      { target: 'https://docs.example.com', label: 'Docs', kind: 'Web page' },
    ],
    {
      actor: 'assistant',
      anchor: makeAnchor({ at: 100, order: 1 }),
      resolveTargetSessionId: () => 'baka-1',
      skipAmbiguousAttachments: true,
    },
  );
  assert.deepEqual(
    mentions.map((m) => [m.label, m.targetSessionId]),
    [
      ['Known worker', 'worker-2'],
      ['Docs', 'baka-1'],
    ],
  );
});

test('SessionAssetIndex and aggregateSessionAssetMentions keep >500 assets searchable by default', () => {
  const index = new SessionAssetIndex();
  const allMentions = [];
  const changed = index.batch(() => {
    for (let i = 1; i <= 600; i++) {
      const target = `docs/report-${i}.pdf`;
      const mentions = extractDocumentAssetMentions(
        [{ target, label: `report-${i}.pdf`, kind: 'File' }],
        {
          actor: 'assistant',
          anchor: makeAnchor({
            entryKey: `row-${i}`,
            sourceKey: `row:${i}`,
            at: i * 10,
            order: i,
          }),
          resolveTargetSessionId: () => 's1',
        },
      );
      allMentions.push(...mentions);
      index.upsertSource(`row:${i}`, { id: i }, () => mentions);
    }
  });
  assert.equal(changed, true);
  assert.equal(index.size(), 600);
  const earliestMatch = filterSessionAssets(index.list(), {
    filter: 'files',
    query: 'report-1.pdf',
  });
  assert.equal(earliestMatch.length, 1);
  assert.equal(earliestMatch[0].label, 'report-1.pdf');

  const aggregated = aggregateSessionAssetMentions(allMentions);
  assert.equal(aggregated.length, 600);
});

test('SessionAssetIndex.batch coalesces bulk updates and returns false when batch makes no semantic change', () => {
  const index = new SessionAssetIndex();
  const makeMentions = (id, at) =>
    extractDocumentAssetMentions([{ target: `src/f${id}.ts`, label: `f${id}.ts`, kind: 'File' }], {
      actor: 'user',
      anchor: makeAnchor({ entryKey: `r-${id}`, sourceKey: `s-${id}`, at, order: id }),
      resolveTargetSessionId: () => 's1',
    });

  const firstChanged = index.batch(() => {
    for (let i = 1; i <= 20; i++) {
      index.upsertSource(`s-${i}`, { i }, () => makeMentions(i, i * 100));
    }
  });
  assert.equal(firstChanged, true);
  const publishedBefore = index.list();
  assert.equal(publishedBefore.length, 20);
  assert.equal(publishedBefore[0].label, 'f20.ts');

  const noopChanged = index.batch(() => {
    for (let i = 1; i <= 20; i++) {
      index.upsertSource(`s-${i}`, { i }, () => makeMentions(i, i * 100), { force: true });
    }
  });
  assert.equal(noopChanged, false);
  assert.equal(index.list(), publishedBefore);

  const nestedChanged = index.batch(() => {
    index.batch(() => {
      index.removeSource('s-20');
    });
    assert.equal(index.list(), publishedBefore);
    index.removeSource('s-19');
  });
  assert.equal(nestedChanged, true);
  assert.equal(index.size(), 18);
  assert.equal(index.list()[0].label, 'f18.ts');
});

test('compareAnchors orders same-turn baka SendUser messages numerically by bakaSequence and stays transitive', () => {
  const seq9 = makeAnchor({
    entryKey: 'baka/turn-1',
    sourceKey: 'baka:turn-1:9:0',
    sourceKind: 'baka',
    turnId: 'turn-1',
    at: 5000,
    order: 2,
    bakaSequence: 9,
    bakaIndex: 0,
  });
  const seq10 = makeAnchor({
    entryKey: 'baka/turn-1',
    sourceKey: 'baka:turn-1:10:0',
    sourceKind: 'baka',
    turnId: 'turn-1',
    at: 5000,
    order: 1,
    bakaSequence: 10,
    bakaIndex: 0,
  });
  const seq10Idx1 = makeAnchor({
    entryKey: 'baka/turn-1',
    sourceKey: 'baka:turn-1:10:1',
    sourceKind: 'baka',
    turnId: 'turn-1',
    at: 5000,
    order: 0,
    bakaSequence: 10,
    bakaIndex: 1,
  });
  assert.ok(compareAnchors(seq9, seq10) < 0);
  assert.ok(compareAnchors(seq10, seq10Idx1) < 0);
  assert.ok(compareAnchors(seq9, seq10Idx1) < 0);

  const index = new SessionAssetIndex();
  const m9 = extractDocumentAssetMentions(
    [{ target: 'docs/spec.md', label: 'Spec', kind: 'File' }],
    { actor: 'assistant', anchor: seq9, resolveTargetSessionId: () => 'baka-1' },
  );
  const m10 = extractDocumentAssetMentions(
    [{ target: 'docs/spec.md', label: 'Spec', kind: 'File' }],
    { actor: 'assistant', anchor: seq10, resolveTargetSessionId: () => 'baka-1' },
  );
  index.upsertSource('baka:turn-1:9:0', {}, () => m9);
  index.upsertSource('baka:turn-1:10:0', {}, () => m10);
  assert.equal(index.list()[0].firstAnchor.bakaSequence, 9);
  assert.equal(index.list()[0].latestAnchor.bakaSequence, 10);

  const pool = [
    seq9,
    seq10,
    seq10Idx1,
    makeAnchor({ at: 5000, entryKey: 'row-a', sourceKey: 'row:a', order: 0 }),
    makeAnchor({
      at: 5000,
      entryKey: 'row-b',
      sourceKey: 'row:b',
      order: 1,
      historyOrder: { path: [3], itemIndex: 0 },
    }),
  ];
  for (const a of pool) {
    for (const b of pool) {
      assert.equal(Math.sign(compareAnchors(a, b)) + Math.sign(compareAnchors(b, a)), 0);
      for (const c of pool) {
        if (compareAnchors(a, b) <= 0 && compareAnchors(b, c) <= 0) {
          assert.ok(compareAnchors(a, c) <= 0);
        }
      }
    }
  }
});

test('normalizeAssetTarget accepts literal percent filenames like links.rs while rejecting control bytes', () => {
  const literalPct = normalizeAssetTarget('reports/q4_100%.pdf', {
    anchorSessionId: 's1',
    defaultTargetSessionId: 's1',
  });
  const encodedPct = normalizeAssetTarget('reports/q4_100%25.pdf', {
    anchorSessionId: 's1',
    defaultTargetSessionId: 's1',
  });
  assert.ok(literalPct);
  assert.ok(encodedPct);
  assert.equal(literalPct.canonicalPath, 'reports/q4_100%.pdf');
  assert.equal(literalPct.key, encodedPct.key);

  for (const bad of [
    'file:///tmp/%00',
    'file:///tmp/%00%FF',
    'docs/%00%GG',
    'docs/%1B%ff',
    'docs/%C2%85.md',
    'docs/%C2%85%FF.md',
  ]) {
    assert.equal(
      normalizeAssetTarget(bad, { anchorSessionId: 's1', defaultTargetSessionId: 's1' }),
      null,
      `expected ${bad} to be rejected`,
    );
  }
});

test('compact RowCoverageSummary and WorkerReportSummary preserve completeness and attribution without raw text', () => {
  const truncated = toRowCoverageSummary({
    text: 'part',
    fragments: [{ offset: 0, text: 'part' }],
    totalBytes: 10,
    metadataThrough: 50,
  });
  const completeOld = toRowCoverageSummary({
    text: '0123456789',
    fragments: [{ offset: 0, text: '0123456789' }],
    totalBytes: 10,
    metadataThrough: 50,
  });
  const completeNew = toRowCoverageSummary({
    text: '0123456789',
    fragments: [{ offset: 0, text: '0123456789' }],
    totalBytes: 10,
    metadataThrough: 80,
  });
  assert.equal(isMoreCompleteCoverage(undefined, truncated), true);
  assert.equal(isMoreCompleteCoverage(truncated, completeOld), true);
  assert.equal(isMoreCompleteCoverage(completeOld, truncated), false);
  assert.equal(isMoreCompleteCoverage(completeOld, completeOld), false);
  assert.equal(isMoreCompleteCoverage(completeOld, completeNew), true);

  const workerA = extractWorkerReportSummary({
    key: 'r1',
    role: 'user',
    field: 'body',
    text: 'Done: attachment:img_1 and maka://runtime/attachments/img_shared',
    metadataThrough: 10,
    origin: { kind: 'baka_worker', sessionId: 'worker-A' },
  });
  const workerB = extractWorkerReportSummary({
    key: 'r2',
    role: 'user',
    field: 'body',
    text: 'Also saw attachment:img_shared',
    metadataThrough: 11,
    origin: { kind: 'session_completion', sessionId: 'worker-B' },
  });
  const nonReport = extractWorkerReportSummary({
    key: 'r3',
    role: 'user',
    field: 'body',
    text: 'attachment:img_1',
    metadataThrough: 12,
    origin: { kind: 'automation', automationId: 'auto-1' },
  });
  assert.ok(workerA);
  assert.ok(workerB);
  assert.equal(nonReport, null);
  assert.equal(
    reportedImageSessionFromSummaries([workerA, workerB], 'attachment:img_1'),
    'worker-A',
  );
  assert.equal(
    reportedImageSessionFromSummaries([workerA, workerB], 'maka://runtime/attachments/img_shared'),
    undefined,
  );
});

test('extractHistoryAttachmentMentions uses localized fallback formatter when attachment name is blank', () => {
  const mentions = extractHistoryAttachmentMentions(
    [{ name: '   ', mimeType: 'application/pdf', bytes: 128, kind: 'file' }],
    {
      targetSessionId: 's1',
      position: { kind: 'committed', sequence: 1, index: 0 },
      through: 5,
      anchor: makeAnchor(),
      formatFallbackLabel: (n) => `附件 ${n}`,
    },
  );
  assert.equal(mentions.length, 1);
  assert.equal(mentions[0].label, '附件 1');
});

test('SessionAssetIndex.batch defers materialization for 2000 mentions of the same asset and matches full rebuild', () => {
  const index = new SessionAssetIndex();
  const allMentions = [];
  const t0 = performance.now();
  const changed = index.batch(() => {
    for (let i = 1; i <= 2000; i++) {
      const mentions = extractDocumentAssetMentions(
        [{ target: 'docs/shared.pdf', label: 'shared.pdf', kind: 'File' }],
        {
          actor: i % 2 === 0 ? 'assistant' : 'user',
          anchor: makeAnchor({
            entryKey: `row-${i}`,
            sourceKey: `row:${i}`,
            at: i * 10,
            order: i,
          }),
          resolveTargetSessionId: () => 's1',
        },
      );
      allMentions.push(...mentions);
      index.upsertSource(`row:${i}`, { id: i }, () => mentions);
    }
  });
  const elapsedMs = performance.now() - t0;
  assert.equal(changed, true);
  assert.equal(index.size(), 1);
  assert.ok(elapsedMs < 2000, `expected O(N) batched materialization, took ${elapsedMs}ms`);

  const rebuilt = aggregateSessionAssetMentions(allMentions);
  assert.deepEqual(index.list(), rebuilt);
  assert.equal(index.list()[0].occurrenceCount, 2000);
  assert.equal(index.list()[0].firstAnchor.entryKey, 'row-1');
  assert.equal(index.list()[0].latestAnchor.entryKey, 'row-2000');

  const afterRemove = index.batch(() => {
    for (let i = 1001; i <= 2000; i++) {
      index.removeSource(`row:${i}`);
    }
  });
  assert.equal(afterRemove, true);
  assert.equal(index.list()[0].occurrenceCount, 1000);
  assert.equal(index.list()[0].latestAnchor.entryKey, 'row-1000');
});

test('SessionAssetIndex with lightweight RowCoverageSummary ref caches by summary and does not retain row text', () => {
  const index = new SessionAssetIndex();
  const makeLargeRow = (key, payload) => ({
    key,
    role: 'assistant',
    field: 'body',
    text: `See [Spec](docs/spec.md) ${payload}`,
    fragments: [{ offset: 0, text: `See [Spec](docs/spec.md) ${payload}` }],
    totalBytes: Buffer.byteLength(`See [Spec](docs/spec.md) ${payload}`, 'utf8'),
    metadataThrough: 10,
  });

  let extractCalls = 0;
  const row = makeLargeRow('r-large', 'x'.repeat(32_768));
  const summary = toRowCoverageSummary(row);
  index.upsertSource('row:r-large', summary, () => {
    extractCalls += 1;
    return extractDocumentAssetMentions([{ target: 'docs/spec.md', label: 'Spec', kind: 'File' }], {
      actor: 'assistant',
      anchor: makeAnchor({ entryKey: 'r-large', sourceKey: 'r-large', at: 100, order: 1 }),
      resolveTargetSessionId: () => 's1',
    });
  });
  assert.equal(extractCalls, 1);

  const secondChanged = index.upsertSource('row:r-large', summary, () => {
    extractCalls += 1;
    return [];
  });
  assert.equal(secondChanged, false);
  assert.equal(extractCalls, 1);

  const published = index.list()[0];
  assert.equal(published.label, 'Spec');
  assert.equal('text' in published, false);
  assert.equal('fragments' in published, false);
});

test('floating jump resolution succeeds when fallback is captured before synchronous inspector cleanup', () => {
  const turnFallbackPositions = new Map([
    [
      'turn-88',
      {
        position: { kind: 'committed', sequence: 880, index: 0 },
        through: 1200,
        field: 'body',
      },
    ],
  ]);
  const anchor = makeAnchor({
    entryKey: 'baka/turn-88',
    sourceKey: 'baka:turn-88:1:0',
    sourceKind: 'baka',
    turnId: 'turn-88',
  });

  const capturedFallback = turnFallbackPositions.get('turn-88');
  const resolvedBeforeClose = resolveBakaTurnJumpTarget({
    anchor,
    loadedEntryKeys: ['baka/turn-120'],
    hasLandmark: false,
    turnFallback: capturedFallback,
    defaultThrough: 1500,
  });
  turnFallbackPositions.clear();
  assert.equal(resolvedBeforeClose.kind, 'fallback');
  assert.equal(resolvedBeforeClose.fallback.through, 1200);

  const resolvedAfterClose = resolveBakaTurnJumpTarget({
    anchor,
    loadedEntryKeys: ['baka/turn-120'],
    hasLandmark: false,
    turnFallback: turnFallbackPositions.get('turn-88'),
    defaultThrough: 1500,
  });
  assert.deepEqual(resolvedAfterClose, { kind: 'unavailable' });
});

test('SessionAssetIndex publishes one new leading asset without re-ranking older anchors', () => {
  const index = new SessionAssetIndex();
  let reads = 0;
  const add = (i, at = i) => {
    const sourceKey = `row:${i}`;
    const anchor = {
      ...makeAnchor({ sourceKey }),
      get at() {
        reads++;
        return at;
      },
    };
    index.upsertSource(sourceKey, {}, () =>
      extractDocumentAssetMentions([{ target: `docs/${i}.pdf`, kind: 'File', label: 'Doc' }], {
        actor: 'assistant',
        anchor,
        resolveTargetSessionId: () => 's1',
      }),
    );
  };
  index.batch(() => {
    for (let i = 0; i < 100; i++) add(i);
  });
  const previous = index.list();
  reads = 0;
  index.batch(() => add(100));
  assert.ok(reads < 20, `expected bounded anchor reads for one new head, got ${reads}`);
  assert.equal(previous.length, 100);
  assert.equal(index.list()[0].latestAnchor.at, 100);
  assert.deepEqual(index.list().slice(1), previous);
  add(100, 101);
  assert.equal(index.list()[0].latestAnchor.at, 101);
  assert.equal(index.list().length, 101);
  assert.equal(index.removeSource('row:100'), true);
  assert.deepEqual(index.list(), previous);
});

test('SessionAssetIndex incrementally merges repeated asset across 500 8-row batches in O(N) matching full rebuild', () => {
  const index = new SessionAssetIndex();
  const allMentions = [];
  let anchorReads = 0;
  const pages = 500;
  const pageSize = 8;
  const total = pages * pageSize;

  for (let p = 0; p < pages; p++) {
    index.batch(() => {
      for (let j = 0; j < pageSize; j++) {
        const i = p * pageSize + j + 1;
        const baseAnchor = makeAnchor({
          entryKey: `row-${i}`,
          sourceKey: `row:${i}`,
          at: i * 10,
          order: i,
        });
        const trackedAnchor = new Proxy(baseAnchor, {
          get(target, prop, receiver) {
            if (prop === 'at') anchorReads += 1;
            return Reflect.get(target, prop, receiver);
          },
        });
        const mention = extractDocumentAssetMentions(
          [
            {
              target: 'docs/report.pdf',
              label: i % 17 === 0 ? `Quarterly Report ${i}` : 'docs/report.pdf',
              kind: 'File',
            },
          ],
          {
            actor: i % 3 === 0 ? 'user' : 'assistant',
            anchor: trackedAnchor,
            resolveTargetSessionId: () => 's1',
          },
        )[0];
        allMentions.push(mention);
        index.upsertSource(`row:${i}`, { id: i }, () => [mention]);
      }
    });
  }

  assert.equal(index.size(), 1);
  // Pure additive path across 500 independent 8-row batches must stay O(N), not O(N^2) (~1M+ reads).
  assert.ok(
    anchorReads < total * 12,
    `expected linear anchor reads across paginated batches, got ${anchorReads} for ${total} mentions`,
  );

  const rebuilt = aggregateSessionAssetMentions(allMentions);
  assert.deepEqual(index.list(), rebuilt);
  assert.equal(index.list()[0].occurrenceCount, total);
  assert.equal(index.list()[0].firstAnchor.entryKey, 'row-1');
  assert.equal(index.list()[0].latestAnchor.entryKey, `row-${total}`);

  const replacement = extractDocumentAssetMentions(
    [{ target: 'docs/other.pdf', label: 'Other', kind: 'File' }],
    {
      actor: 'user',
      anchor: makeAnchor({ entryKey: 'row-1', sourceKey: 'row:1', at: 10, order: 1 }),
      resolveTargetSessionId: () => 's1',
    },
  );
  index.upsertSource('row:1', { id: 'replaced' }, () => replacement, { force: true });
  const expectedAfterReplace = aggregateSessionAssetMentions([
    ...allMentions.slice(1),
    ...replacement,
  ]);
  assert.deepEqual(index.list(), expectedAfterReplace);
});

test('upsertSource leaves prior index state intact on extractor error and partial batch failures still publish consistent snapshots', () => {
  const index = new SessionAssetIndex();
  const initialMentions = extractDocumentAssetMentions(
    [{ target: 'docs/original.pdf', label: 'Original', kind: 'File' }],
    {
      actor: 'user',
      anchor: makeAnchor({ entryKey: 'row-1', sourceKey: 'row:1', at: 100, order: 1 }),
      resolveTargetSessionId: () => 's1',
    },
  );
  index.upsertSource('row:1', { v: 1 }, () => initialMentions);
  const beforeError = index.list();
  assert.equal(beforeError.length, 1);
  assert.equal(beforeError[0].label, 'Original');

  assert.throws(
    () =>
      index.upsertSource(
        'row:1',
        { v: 2 },
        () => {
          throw new Error('boom during re-extract');
        },
        { force: true },
      ),
    /boom during re-extract/,
  );

  assert.equal(index.list(), beforeError);
  assert.equal(index.size(), 1);
  assert.equal(index.removeSource('row:1'), true);
  assert.equal(index.size(), 0);
  assert.equal(index.storedSize(), 0);

  const coverage = new Map();
  let publishedSnapshot = index.list();
  const commitBatch = (fn) => {
    const prev = index.list();
    try {
      index.batch(fn);
    } finally {
      const next = index.list();
      if (next !== prev) publishedSnapshot = next;
    }
  };

  const goodRow = {
    key: 'r-ok',
    role: 'assistant',
    field: 'body',
    text: '[OK](docs/ok.pdf)',
    metadataThrough: 10,
  };
  const badRow = {
    key: 'r-bad',
    role: 'assistant',
    field: 'body',
    text: '[Bad](docs/bad.pdf)',
    metadataThrough: 11,
  };

  assert.throws(
    () =>
      commitBatch(() => {
        const okSummary = toRowCoverageSummary(goodRow);
        index.upsertSource('row:r-ok', okSummary, () =>
          extractDocumentAssetMentions([{ target: 'docs/ok.pdf', label: 'OK', kind: 'File' }], {
            actor: 'assistant',
            anchor: makeAnchor({ entryKey: 'r-ok', sourceKey: 'r-ok', at: 200, order: 1 }),
            resolveTargetSessionId: () => 's1',
          }),
        );
        coverage.set(goodRow.key, okSummary);

        const badSummary = toRowCoverageSummary(badRow);
        index.upsertSource('row:r-bad', badSummary, () => {
          throw new Error('parse failed');
        });
        coverage.set(badRow.key, badSummary);
      }),
    /parse failed/,
  );

  assert.equal(publishedSnapshot, index.list());
  assert.equal(publishedSnapshot.length, 1);
  assert.equal(publishedSnapshot[0].label, 'OK');
  assert.equal(coverage.has('r-ok'), true);
  assert.equal(coverage.has('r-bad'), false);
});

test('memoized bakaView isolates background history scan from watchBakaOutbox readThrough ticks', async () => {
  const events = [];
  let resolveNext = null;
  let version = 0;
  let stableView = 'unknown';
  let scanStarts = 0;
  const listeners = new Set();

  const recomputeStableBakaView = (nextIdentity) => {
    if (Object.is(stableView, nextIdentity)) return;
    stableView = nextIdentity;
    for (const listener of listeners) listener(stableView);
  };

  const pushWatchEvent = (event) => {
    if (resolveNext) {
      const done = resolveNext;
      resolveNext = null;
      done(event);
    } else {
      events.push(event);
    }
  };

  let core = null;
  const host = {
    async query(_endpoint, method) {
      assert.equal(method, 'bakaOutbox');
      return { sessionId: 'baka-1', isBaka: true, through: 1, messages: [] };
    },
    async subscribe() {
      return {
        next: () =>
          events.length > 0
            ? Promise.resolve(events.shift())
            : new Promise((resolve) => {
                resolveNext = resolve;
              }),
        async close() {
          pushWatchEvent(null);
        },
      };
    },
  };

  listeners.add((view) => {
    if (view !== 'unknown') scanStarts += 1;
  });

  core = createBakaTranscriptCore(
    host,
    'baka-1',
    () => {
      version += 1;
      recomputeStableBakaView(core.identity());
    },
    async () => {},
    () => undefined,
  );

  await core.whenIdentified;
  recomputeStableBakaView(core.identity());
  assert.equal(stableView, 'baka');
  assert.equal(scanStarts, 1);

  const versionBeforeTicks = version;
  for (let through = 2; through <= 6; through++) {
    pushWatchEvent({ kind: 'advanced', readThrough: through });
    await new Promise((resolve) => setImmediate(resolve));
  }
  assert.ok(version > versionBeforeTicks);
  assert.equal(core.identity(), 'baka');
  assert.equal(scanStarts, 1);

  recomputeStableBakaView('ordinary');
  assert.equal(scanStarts, 2);

  core.close();
});

test('createScanPublishScheduler coalesces 1000x8 paginated scans, flushes on completion/error, and skips cancelled scans', () => {
  const pages = 1000;
  const pageSize = 8;
  const total = pages * pageSize;

  const makePageMentions = (p) => {
    const out = [];
    for (let j = 0; j < pageSize; j++) {
      const i = p * pageSize + j + 1;
      out.push({
        key: `row:${i}`,
        ref: { id: i },
        mentions: extractDocumentAssetMentions(
          [{ target: `docs/file-${i}.pdf`, label: `file-${i}.pdf`, kind: 'File' }],
          {
            actor: 'assistant',
            anchor: makeAnchor({
              entryKey: `row-${i}`,
              sourceKey: `row:${i}`,
              at: i * 10,
              order: i,
            }),
            resolveTargetSessionId: () => 's1',
          },
        ),
      });
    }
    return out;
  };

  const prebuiltPages = Array.from({ length: pages }, (_, p) => makePageMentions(p));

  const deferredIndex = new SessionAssetIndex();
  let clock = 0;
  let publishCount = 0;
  let latestPublished = [];
  let active = true;
  const scheduler = createScanPublishScheduler(deferredIndex, {
    throttleMs: 250,
    now: () => clock,
    onPublish: (links) => {
      publishCount += 1;
      latestPublished = links;
    },
    isActive: () => active,
  });

  for (let p = 0; p < pages; p++) {
    clock += 1;
    deferredIndex.batch(
      () => {
        for (const item of prebuiltPages[p]) {
          deferredIndex.upsertSource(item.key, item.ref, () => item.mentions);
        }
      },
      { deferPublish: true },
    );
    scheduler.afterPage();
    if (p === 0) {
      assert.equal(publishCount, 1);
      assert.equal(latestPublished.length, pageSize);
    }
  }
  scheduler.finish();

  assert.equal(deferredIndex.size(), total);
  assert.equal(latestPublished.length, total);
  assert.equal(deferredIndex.hasPendingPublish(), false);
  assert.ok(publishCount <= 6, `expected <= 6 coalesced publishes, got ${publishCount}`);

  const singleBatchIndex = new SessionAssetIndex();
  singleBatchIndex.batch(() => {
    for (const page of prebuiltPages) {
      for (const item of page) {
        singleBatchIndex.upsertSource(item.key, item.ref, () => item.mentions);
      }
    }
  });
  assert.deepEqual(deferredIndex.list(), singleBatchIndex.list());

  const liveIndex = new SessionAssetIndex();
  liveIndex.batch(
    () => {
      for (const item of prebuiltPages[0]) {
        liveIndex.upsertSource(item.key, item.ref, () => item.mentions);
      }
    },
    { deferPublish: true },
  );
  assert.equal(liveIndex.size(), 0);
  assert.equal(liveIndex.hasPendingPublish(), true);
  const liveChanged = liveIndex.batch(() => {
    const item = prebuiltPages[1][0];
    liveIndex.upsertSource(item.key, item.ref, () => item.mentions);
  });
  assert.equal(liveChanged, true);
  assert.equal(liveIndex.size(), pageSize + 1);
  assert.equal(liveIndex.hasPendingPublish(), false);

  const errIndex = new SessionAssetIndex();
  let errPublished = [];
  const errScheduler = createScanPublishScheduler(errIndex, {
    throttleMs: 250,
    now: () => 0,
    onPublish: (links) => {
      errPublished = links;
    },
    isActive: () => true,
  });
  assert.throws(() => {
    try {
      for (let p = 0; p < 3; p++) {
        errIndex.batch(
          () => {
            for (const item of prebuiltPages[p]) {
              errIndex.upsertSource(item.key, item.ref, () => item.mentions);
            }
          },
          { deferPublish: true },
        );
        errScheduler.afterPage();
        if (p === 2) throw new Error('rpc failed');
      }
    } finally {
      errScheduler.finish();
    }
  }, /rpc failed/);
  assert.equal(errPublished.length, 3 * pageSize);
  assert.equal(errIndex.hasPendingPublish(), false);

  const cancelledIndex = new SessionAssetIndex();
  let cancelActive = true;
  let cancelPublishes = 0;
  const cancelScheduler = createScanPublishScheduler(cancelledIndex, {
    throttleMs: 250,
    now: () => 0,
    onPublish: () => {
      cancelPublishes += 1;
    },
    isActive: () => cancelActive,
  });
  cancelledIndex.batch(
    () => {
      for (const item of prebuiltPages[0]) {
        cancelledIndex.upsertSource(item.key, item.ref, () => item.mentions);
      }
    },
    { deferPublish: true },
  );
  cancelScheduler.afterPage();
  assert.equal(cancelPublishes, 1);

  cancelledIndex.batch(
    () => {
      for (const item of prebuiltPages[1]) {
        cancelledIndex.upsertSource(item.key, item.ref, () => item.mentions);
      }
    },
    { deferPublish: true },
  );
  cancelActive = false;
  assert.equal(cancelScheduler.finish(), false);
  assert.equal(cancelPublishes, 1);
  assert.equal(cancelledIndex.size(), pageSize);
  cancelledIndex.clear();
  assert.equal(cancelledIndex.hasPendingPublish(), false);
});

test('stableBakaTurns ignores readThrough ticks and no-op regular batch preserves deferred scan queue', async () => {
  const events = [];
  let resolveNext = null;
  let bakaSyncRuns = 0;
  let stableTurns = null;
  const pushWatchEvent = (event) => {
    if (resolveNext) {
      const done = resolveNext;
      resolveNext = null;
      done(event);
    } else {
      events.push(event);
    }
  };
  let core = null;
  const host = {
    async query() {
      return { sessionId: 'baka-1', isBaka: true, through: 1, messages: [] };
    },
    async subscribe() {
      return {
        next: () =>
          events.length > 0
            ? Promise.resolve(events.shift())
            : new Promise((resolve) => {
                resolveNext = resolve;
              }),
        async close() {
          pushWatchEvent(null);
        },
      };
    },
  };
  const recomputeTurns = () => {
    const next = core.turns();
    if (Object.is(stableTurns, next)) return;
    stableTurns = next;
    bakaSyncRuns += 1;
  };
  core = createBakaTranscriptCore(
    host,
    'baka-1',
    () => recomputeTurns(),
    async () => {},
    () => undefined,
  );
  await core.whenIdentified;
  recomputeTurns();
  assert.equal(bakaSyncRuns, 1);

  const index = new SessionAssetIndex();
  const scanMention = extractDocumentAssetMentions(
    [{ target: 'docs/a.pdf', label: 'a.pdf', kind: 'File' }],
    {
      actor: 'assistant',
      anchor: makeAnchor({ entryKey: 'r1', sourceKey: 'row:1', at: 10, order: 1 }),
      resolveTargetSessionId: () => 'baka-1',
    },
  );
  index.batch(
    () => {
      index.upsertSource('row:1', { id: 1 }, () => scanMention);
    },
    { deferPublish: true },
  );
  assert.equal(index.hasPendingPublish(), true);
  assert.equal(index.size(), 0);

  for (let through = 2; through <= 5; through++) {
    pushWatchEvent({ kind: 'advanced', readThrough: through });
    await new Promise((resolve) => setImmediate(resolve));
  }
  assert.equal(bakaSyncRuns, 1);

  const emptyRef = { empty: true };
  const noopChanged = index.batch(() => {
    index.upsertSource('row:empty', emptyRef, () => []);
    index.pruneSources(new Set(), 'baka:');
  });
  assert.equal(noopChanged, false);
  assert.equal(index.hasPendingPublish(), true);
  assert.equal(index.size(), 0);

  const liveMention = extractDocumentAssetMentions(
    [{ target: 'docs/live.pdf', label: 'live.pdf', kind: 'File' }],
    {
      actor: 'assistant',
      anchor: makeAnchor({ entryKey: 'r2', sourceKey: 'row:2', at: 20, order: 2 }),
      resolveTargetSessionId: () => 'baka-1',
    },
  );
  const liveChanged = index.batch(() => {
    index.upsertSource('row:2', { id: 2 }, () => liveMention);
  });
  assert.equal(liveChanged, true);
  assert.equal(index.hasPendingPublish(), false);
  assert.equal(index.size(), 2);

  core.close();
});

test('createScanPublishScheduler bounds slow-RPC 1000x8 scan publishes to O(log N) via geometric watermark', () => {
  const pages = 1000;
  const pageSize = 8;
  const total = pages * pageSize;
  const index = new SessionAssetIndex();
  let clock = 0;
  let publishCount = 0;
  let cumulativePublishedItems = 0;
  const scheduler = createScanPublishScheduler(index, {
    throttleMs: 250,
    now: () => clock,
    onPublish: (links) => {
      publishCount += 1;
      cumulativePublishedItems += links.length;
    },
    isActive: () => true,
  });

  for (let p = 0; p < pages; p++) {
    clock += 500;
    index.batch(
      () => {
        for (let j = 0; j < pageSize; j++) {
          const i = p * pageSize + j + 1;
          index.upsertSource(`row:${i}`, { id: i }, () =>
            extractDocumentAssetMentions(
              [{ target: `docs/slow-${i}.pdf`, label: `slow-${i}.pdf`, kind: 'File' }],
              {
                actor: 'assistant',
                anchor: makeAnchor({
                  entryKey: `row-${i}`,
                  sourceKey: `row:${i}`,
                  at: i * 10,
                  order: i,
                }),
                resolveTargetSessionId: () => 's1',
              },
            ),
          );
        }
      },
      { deferPublish: true },
    );
    scheduler.afterPage();
  }
  scheduler.finish();

  assert.equal(index.size(), total);
  assert.equal(index.hasPendingPublish(), false);
  assert.ok(
    publishCount <= 20,
    `expected O(log N) <= 20 publishes on slow RPC, got ${publishCount}`,
  );
  assert.ok(
    cumulativePublishedItems <= total * 5,
    `expected linear cumulative sort input <= ${total * 5}, got ${cumulativePublishedItems}`,
  );
});

test('upsertSource with new ref producing identical mentions skips rebuild and does not flush deferred scan queue', () => {
  const index = new SessionAssetIndex();
  const makeBakaMention = (label = 'Spec') =>
    extractDocumentAssetMentions([{ target: 'docs/spec.md', label, kind: 'File' }], {
      actor: 'assistant',
      anchor: makeAnchor({
        entryKey: 'baka/t1',
        sourceKey: 'baka:t1:1:0',
        sourceKind: 'baka',
        turnId: 't1',
        at: 1000,
        order: 1,
        bakaSequence: 1,
        bakaIndex: 0,
      }),
      resolveTargetSessionId: () => 'baka-1',
    });

  index.upsertSource('baka:t1:1:0', { rev: 1 }, () => makeBakaMention('Spec'));
  const publishedBefore = index.list();
  const assetBefore = publishedBefore[0];
  assert.equal(publishedBefore.length, 1);

  index.batch(
    () => {
      index.upsertSource('row:older-1', { id: 'older-1' }, () =>
        extractDocumentAssetMentions(
          [{ target: 'docs/older.pdf', label: 'older.pdf', kind: 'File' }],
          {
            actor: 'user',
            anchor: makeAnchor({
              entryKey: 'older-1',
              sourceKey: 'row:older-1',
              at: 500,
              order: 2,
            }),
            resolveTargetSessionId: () => 'baka-1',
          },
        ),
      );
    },
    { deferPublish: true },
  );
  assert.equal(index.hasPendingPublish(), true);
  assert.equal(index.size(), 1);

  const newRef = { rev: 2 };
  const unchangedBatch = index.batch(() => {
    const changed = index.upsertSource('baka:t1:1:0', newRef, () => makeBakaMention('Spec'));
    assert.equal(changed, false);
  });
  assert.equal(unchangedBatch, false);
  assert.equal(index.list(), publishedBefore);
  assert.equal(index.list()[0], assetBefore);
  assert.equal(index.hasPendingPublish(), true);
  assert.equal(index.size(), 1);

  let extractCalls = 0;
  const cachedHit = index.upsertSource('baka:t1:1:0', newRef, () => {
    extractCalls += 1;
    return makeBakaMention('Spec');
  });
  assert.equal(cachedHit, false);
  assert.equal(extractCalls, 0);
  assert.equal(index.hasPendingPublish(), true);

  const realChangeBatch = index.batch(() => {
    index.upsertSource('baka:t1:1:0', { rev: 3 }, () => makeBakaMention('Updated Spec'));
  });
  assert.equal(realChangeBatch, true);
  assert.equal(index.hasPendingPublish(), false);
  assert.equal(index.size(), 2);
  assert.equal(index.list()[0].label, 'Updated Spec');
});

test('normalizeAssetTarget preserves Windows UNC paths and deduplicates Windows workspace paths case-insensitively', () => {
  const winOpts = {
    anchorSessionId: 's1',
    defaultTargetSessionId: 's1',
    workspacePath: 'C:\\Users\\ELAINA\\proj',
  };
  const rel = normalizeAssetTarget('src/app.ts', winOpts);
  const mixedAbs = normalizeAssetTarget('C:\\Users\\elaina\\proj\\src\\app.ts', winOpts);
  const fileUrl = normalizeAssetTarget('file:///c:/users/elaina/proj/src/app.ts', winOpts);
  const verbatimAbs = normalizeAssetTarget(
    '\\\\?\\C:\\Users\\elaina\\proj\\src\\app.ts:10-20',
    winOpts,
  );
  assert.ok(rel && mixedAbs && fileUrl && verbatimAbs);
  assert.equal(rel.canonicalPath, 'src/app.ts');
  assert.equal(mixedAbs.canonicalPath, 'src/app.ts');
  assert.equal(fileUrl.canonicalPath, 'src/app.ts');
  assert.equal(verbatimAbs.canonicalPath, 'src/app.ts');
  assert.equal(verbatimAbs.openTarget, 'C:\\Users\\elaina\\proj\\src\\app.ts#L10-L20');
  assert.equal(verbatimAbs.copyTarget, '\\\\?\\C:\\Users\\elaina\\proj\\src\\app.ts:10-20');
  assert.equal(mixedAbs.key, rel.key);
  assert.equal(fileUrl.key, rel.key);
  assert.equal(verbatimAbs.key, rel.key);

  const unc = normalizeAssetTarget('\\\\server\\share\\docs\\spec.pdf', winOpts);
  const verbatimUnc = normalizeAssetTarget('\\\\?\\UNC\\server\\share\\docs\\spec.pdf', winOpts);
  assert.ok(unc && verbatimUnc);
  assert.equal(unc.canonicalPath, '//server/share/docs/spec.pdf');
  assert.equal(verbatimUnc.canonicalPath, '//server/share/docs/spec.pdf');
  assert.equal(unc.openTarget, '\\\\server\\share\\docs\\spec.pdf');
  assert.equal(verbatimUnc.openTarget, '\\\\server\\share\\docs\\spec.pdf');
  assert.equal(verbatimUnc.copyTarget, '\\\\?\\UNC\\server\\share\\docs\\spec.pdf');
  assert.equal(unc.key, verbatimUnc.key);

  const uncWsOpts = {
    anchorSessionId: 's1',
    defaultTargetSessionId: 's1',
    workspacePath: '\\\\SERVER\\Share\\repo\\',
  };
  const uncWsFile = normalizeAssetTarget('\\\\server\\share\\repo\\src\\app.ts', uncWsOpts);
  assert.ok(uncWsFile);
  assert.equal(uncWsFile.canonicalPath, 'src/app.ts');

  const fwdUncWsFile = normalizeAssetTarget('\\\\server\\share\\repo\\src\\app.ts', {
    anchorSessionId: 's1',
    defaultTargetSessionId: 's1',
    workspacePath: '//SERVER/Share/repo/',
  });
  assert.ok(fwdUncWsFile);
  assert.equal(fwdUncWsFile.canonicalPath, 'src/app.ts');

  // Slash-only root workspacePath ('/') must not strip Windows UNC paths into relative paths.
  const uncUnderRootWs = normalizeAssetTarget('\\\\server\\share\\docs\\spec.pdf', {
    anchorSessionId: 's1',
    defaultTargetSessionId: 's1',
    workspacePath: '/',
  });
  assert.ok(uncUnderRootWs);
  assert.equal(uncUnderRootWs.canonicalPath, '//server/share/docs/spec.pdf');

  // Drive-root paths normalize drive letter case consistently.
  const lowerDriveRoot = normalizeAssetTarget('c:\\', winOpts);
  const upperDriveRoot = normalizeAssetTarget('C:\\', winOpts);
  assert.ok(lowerDriveRoot && upperDriveRoot);
  assert.equal(lowerDriveRoot.canonicalPath, 'C:');
  assert.equal(lowerDriveRoot.key, upperDriveRoot.key);

  // Protocol-relative URLs remain rejected.
  assert.equal(normalizeAssetTarget('//cdn.example.com/spec.pdf', winOpts), null);

  // POSIX workspace paths remain case-sensitive.
  const posixOpts = {
    anchorSessionId: 's1',
    defaultTargetSessionId: 's1',
    workspacePath: '/Users/alice/proj',
  };
  const posixDifferentCase = normalizeAssetTarget('/Users/Alice/proj/src/app.ts', posixOpts);
  assert.ok(posixDifferentCase);
  assert.equal(posixDifferentCase.canonicalPath, '/Users/Alice/proj/src/app.ts');
});

test('extractFoldedWorkerReportSummaries preserves multi-worker attachment attribution and ambiguity rejection', () => {
  const summaries = extractFoldedWorkerReportSummaries({
    key: 'row-folded-1',
    metadataThrough: 42,
    foldedWork: {
      reportedAttachments: [
        { attachmentId: 'img_z', sessionId: 'worker-z' },
        { attachmentId: 'img_a', sessionId: 'worker-a' },
        { attachmentId: 'img_shared', sessionId: 'worker-z' },
        { attachmentId: 'img_shared', sessionId: 'worker-a' },
      ],
    },
  });
  assert.equal(summaries.length, 2);
  assert.equal(reportedImageSessionFromSummaries(summaries, 'attachment:img_z'), 'worker-z');
  assert.equal(
    reportedImageSessionFromSummaries(summaries, 'maka://runtime/attachments/img_a'),
    'worker-a',
  );
  assert.equal(reportedImageSessionFromSummaries(summaries, 'attachment:img_shared'), undefined);
});

test('createDocumentTargetsCache skips plain prose and reuses parsed targets across lookups', () => {
  const cache = createDocumentTargetsCache(2);
  let parseCount = 0;
  const parse = (source) => {
    parseCount += 1;
    return {
      blocks: [
        {
          type: 'paragraph',
          content: [
            { type: 'link', url: source.includes('a.ts') ? './a.ts' : './b.ts', content: [] },
          ],
        },
      ],
    };
  };

  assert.equal(mayContainMarkdownTarget('Plain response without links or images.'), false);
  assert.deepEqual(cache.get('Plain response without links or images.', parse), []);
  assert.equal(parseCount, 0);

  const first = cache.get('Inspect [a](./a.ts)', parse);
  const second = cache.get('Inspect [a](./a.ts)', parse);
  assert.equal(parseCount, 1);
  assert.equal(second, first);
  assert.equal(first[0].target, './a.ts');

  cache.get('Inspect [b](./b.ts)', parse);
  cache.get('Inspect [a](./a.ts)', parse);
  assert.equal(parseCount, 2);

  // Evicts least recently used ('./b.ts'), keeping './a.ts' hot.
  cache.get('Inspect [c](./c.ts)', parse);
  assert.equal(parseCount, 3);
  cache.get('Inspect [a](./a.ts)', parse);
  assert.equal(parseCount, 3);
});
