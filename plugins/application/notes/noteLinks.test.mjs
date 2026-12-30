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
import { readFileSync } from 'node:fs';
import test from 'node:test';
import {
  buildWikiSuggestionInsertText,
  computeCollectionBacklinks,
  createNoteLinkIndex,
  extractAllNoteLinks,
  extractNoteLinks,
  findExternalLinkInSpans,
  findInlineNoteLinkAtPos,
  mergeHostAndLocalBacklinks,
  normalizeNoteUriTarget,
  noteLinkDecorationSignature,
  percentDecodeFaultTolerant,
  planCreateNoteFromLinkTarget,
  resolveNoteLink,
  resolveNoteLinkWithIndex,
  resolvePersonalUriTarget,
  scanDocLinks,
  stableLinkChipKey,
} from './ui/noteLinks.ts';

const sharedFixtures = JSON.parse(
  readFileSync(new URL('./link-extraction.fixtures.json', import.meta.url), 'utf8'),
);

test('shared fixture contract matches TypeScript extraction byte-for-byte with Rust', () => {
  assert.ok(sharedFixtures.cases.length > 0);
  for (const fixtureCase of sharedFixtures.cases) {
    assert.deepEqual(
      extractAllNoteLinks(fixtureCase.markdown),
      fixtureCase.expectedLinks,
      fixtureCase.name,
    );
    assert.deepEqual(
      extractNoteLinks(fixtureCase.markdown),
      fixtureCase.expectedTyped,
      fixtureCase.name,
    );
  }
});

test('percentDecodeFaultTolerant and normalizeNoteUriTarget handle malformed escapes and uppercase scheme', () => {
  assert.equal(percentDecodeFaultTolerant('projects/100%ZZ/plan%20a'), 'projects/100%ZZ/plan a');
  assert.equal(
    normalizeNoteUriTarget('NOTE:///projects/design%20doc#sec?q=1'),
    'projects/design doc',
  );
  assert.equal(normalizeNoteUriTarget('note://'), null);
  assert.equal(normalizeNoteUriTarget('https://example.com'), null);
});

test('resolveNoteLink separates exact note:// from symbolic [[...]], prioritizes personal over workspace, and flags ambiguity', () => {
  const items = [
    {
      key: 'personal:projects/roadmap',
      scope: 'personal',
      title: 'Roadmap',
      subtitle: 'Personal note',
      personalId: 'projects/roadmap',
      links: [],
    },
    {
      key: 'workspace:docs/roadmap.md',
      scope: 'workspace',
      title: 'Roadmap',
      subtitle: 'docs/roadmap.md',
      workspaceLabel: 'docs/roadmap.md',
      links: [],
    },
    {
      key: 'personal:team/spec',
      scope: 'personal',
      title: 'Shared Title',
      subtitle: 'Personal note',
      personalId: 'team/spec',
      links: ['projects/roadmap'],
    },
    {
      key: 'personal:archive/spec',
      scope: 'personal',
      title: 'Shared Title',
      subtitle: 'Personal note',
      personalId: 'archive/spec',
      links: ['note://projects/roadmap#top'],
    },
    {
      key: 'personal:inbox/triage',
      scope: 'personal',
      title: 'Triage',
      subtitle: 'Personal note',
      personalId: 'inbox/triage',
      links: ['Shared Title', 'roadmap'],
    },
    {
      key: 'workspace:notes/ext.md',
      scope: 'workspace',
      title: 'Workspace Summary',
      subtitle: 'notes/ext.md',
      workspaceLabel: 'notes/ext.md',
      links: ['Roadmap'],
    },
  ];

  const uriOk = resolveNoteLink('NOTE://projects/roadmap#h1', items, 'auto');
  assert.equal(uriOk.kind, 'resolved');
  assert.equal(uriOk.item.personalId, 'projects/roadmap');
  assert.equal(uriOk.matchedBy, 'exact_id');

  const uriNoTitleFallback = resolveNoteLink('note://Roadmap', items, 'auto');
  assert.equal(uriNoTitleFallback.kind, 'missing');
  assert.equal(uriNoTitleFallback.normalizedTarget, 'Roadmap');

  const uriNoWorkspaceFallback = resolveNoteLink('note://docs/roadmap.md', items, 'auto');
  assert.equal(uriNoWorkspaceFallback.kind, 'missing');

  const personalWins = resolveNoteLink('Roadmap', items, 'wikilink');
  assert.equal(personalWins.kind, 'resolved');
  assert.equal(personalWins.item.key, 'personal:projects/roadmap');
  assert.equal(personalWins.matchedBy, 'title');

  const wsPath = resolveNoteLink('docs/roadmap.md', items, 'wikilink');
  assert.equal(wsPath.kind, 'resolved');
  assert.equal(wsPath.item.key, 'workspace:docs/roadmap.md');
  assert.equal(wsPath.matchedBy, 'workspace_path');

  const dupTitle = resolveNoteLink('Shared Title', items, 'wikilink');
  assert.equal(dupTitle.kind, 'ambiguous');
  assert.equal(dupTitle.matchedBy, 'title');
  assert.deepEqual(
    dupTitle.candidates.map((c) => c.personalId),
    ['team/spec', 'archive/spec'],
  );

  const dupLeaf = resolveNoteLink('spec', items, 'wikilink');
  assert.equal(dupLeaf.kind, 'ambiguous');
  assert.equal(dupLeaf.matchedBy, 'unique_leaf_id');
  assert.equal(dupLeaf.candidates.length, 2);

  assert.equal(resolvePersonalUriTarget('note://projects/roadmap', items).kind, 'personal');
  assert.equal(resolvePersonalUriTarget('note://Shared%20Title', items).kind, 'missing');
  assert.equal(resolvePersonalUriTarget('note://', items).kind, 'empty');

  const roadmapBacklinks = computeCollectionBacklinks(
    { scope: 'personal', personalId: 'projects/roadmap', title: 'Roadmap' },
    items,
  );
  assert.deepEqual(
    roadmapBacklinks.map((i) => i.key),
    [
      'personal:team/spec',
      'personal:archive/spec',
      'personal:inbox/triage',
      'workspace:notes/ext.md',
    ],
  );

  const teamSpecBacklinks = computeCollectionBacklinks(
    { scope: 'personal', personalId: 'team/spec', title: 'Shared Title' },
    items,
  );
  assert.deepEqual(teamSpecBacklinks, []);

  const merged = mergeHostAndLocalBacklinks(['archive/spec', 'team/spec'], roadmapBacklinks, items);
  assert.deepEqual(
    merged.map((i) => i.key),
    ['personal:archive/spec', 'personal:team/spec', 'workspace:notes/ext.md'],
  );

  assert.equal(
    buildWikiSuggestionInsertText({ title: 'Shared Title', personalId: 'team/spec' }, items),
    '[[team/spec|Shared Title]]',
  );
  assert.equal(
    buildWikiSuggestionInsertText({ title: 'Triage', personalId: 'inbox/triage' }, items),
    '[[Triage]]',
  );
});

test('buildWikiSuggestionInsertText disambiguates workspace files shadowed by personal notes or sibling workspace files', () => {
  const items = [
    {
      key: 'personal:n-1',
      scope: 'personal',
      title: 'Roadmap',
      subtitle: 'Personal note',
      personalId: 'n-1',
      links: [],
      linkRefs: [],
    },
    {
      key: 'workspace:Roadmap.md',
      scope: 'workspace',
      title: 'Roadmap',
      subtitle: 'Roadmap.md',
      workspaceLabel: 'Roadmap.md',
      links: [],
      linkRefs: [],
    },
    {
      key: 'workspace:docs/Roadmap.md',
      scope: 'workspace',
      title: 'Roadmap',
      subtitle: 'docs/Roadmap.md',
      workspaceLabel: 'docs/Roadmap.md',
      links: [],
      linkRefs: [],
    },
    {
      key: 'workspace:notes/UniqueDoc.md',
      scope: 'workspace',
      title: 'UniqueDoc',
      subtitle: 'notes/UniqueDoc.md',
      workspaceLabel: 'notes/UniqueDoc.md',
      links: [],
      linkRefs: [],
    },
  ];

  // Root workspace file shadowed by personal note "Roadmap" emits [[Roadmap.md|Roadmap]] and round-trips to itself.
  const rootInsert = buildWikiSuggestionInsertText(items[1], items);
  assert.equal(rootInsert, '[[Roadmap.md|Roadmap]]');
  const rootExtracted = extractNoteLinks(rootInsert);
  assert.equal(rootExtracted.length, 1);
  const rootResolved = resolveNoteLink(rootExtracted[0].target, items, rootExtracted[0].syntax);
  assert.equal(rootResolved.kind, 'resolved');
  assert.equal(rootResolved.item.key, 'workspace:Roadmap.md');

  // Subfolder workspace file emits [[docs/Roadmap.md|Roadmap]] and round-trips to itself.
  const subInsert = buildWikiSuggestionInsertText(items[2], items);
  assert.equal(subInsert, '[[docs/Roadmap.md|Roadmap]]');
  const subExtracted = extractNoteLinks(subInsert);
  assert.equal(subExtracted.length, 1);
  const subResolved = resolveNoteLink(subExtracted[0].target, items, subExtracted[0].syntax);
  assert.equal(subResolved.kind, 'resolved');
  assert.equal(subResolved.item.key, 'workspace:docs/Roadmap.md');

  // Personal note still resolves uniquely via bare title.
  const personalInsert = buildWikiSuggestionInsertText(items[0], items);
  assert.equal(personalInsert, '[[Roadmap]]');
  const personalResolved = resolveNoteLink('Roadmap', items, 'wikilink');
  assert.equal(personalResolved.kind, 'resolved');
  assert.equal(personalResolved.item.key, 'personal:n-1');

  // Unshadowed workspace file still uses clean bare title.
  assert.equal(buildWikiSuggestionInsertText(items[3], items), '[[UniqueDoc]]');
});

test('decoded note:// IDs containing # are never stripped a second time in resolution or backlinks', () => {
  const sourceMd = 'Read [C Sharp](note://C%23) and [C Sharp Section](note://C%23#generics).';
  const extracted = extractNoteLinks(sourceMd);
  assert.deepEqual(extracted, [{ syntax: 'note_uri', target: 'C#' }]);

  const items = [
    {
      key: 'personal:C',
      scope: 'personal',
      title: 'C',
      subtitle: 'Personal note',
      personalId: 'C',
      links: [],
      linkRefs: [],
    },
    {
      key: 'personal:C#',
      scope: 'personal',
      title: 'C#',
      subtitle: 'Personal note',
      personalId: 'C#',
      links: [],
      linkRefs: [],
    },
    {
      key: 'personal:lang-guide',
      scope: 'personal',
      title: 'Language Guide',
      subtitle: 'Personal note',
      personalId: 'lang-guide',
      links: extractAllNoteLinks(sourceMd),
      linkRefs: extracted,
    },
  ];

  // Extracted decoded note_uri target "C#" must resolve to "C#", never "C".
  const resolved = resolveNoteLink('C#', items, 'note_uri');
  assert.equal(resolved.kind, 'resolved');
  assert.equal(resolved.item.personalId, 'C#');

  // Inline doc scanning for [C Sharp](note://C%23) must resolve to "C#".
  const scanned = scanDocLinks({
    type: 'doc',
    content: [
      {
        type: 'paragraph',
        content: [
          {
            type: 'text',
            text: 'C Sharp',
            marks: [{ type: 'link', attrs: { href: 'note://C%23' } }],
          },
        ],
      },
    ],
  });
  assert.equal(scanned.noteLinks.length, 1);
  assert.equal(scanned.noteLinks[0].target, 'C#');
  const inlineResolved = resolveNoteLink(
    scanned.noteLinks[0].target,
    items,
    scanned.noteLinks[0].syntax,
  );
  assert.equal(inlineResolved.kind, 'resolved');
  assert.equal(inlineResolved.item.personalId, 'C#');

  // Backlinks must land on "C#" and NOT on "C".
  const cBacklinks = computeCollectionBacklinks(
    { scope: 'personal', personalId: 'C', title: 'C' },
    items,
  );
  assert.deepEqual(cBacklinks, []);

  const cSharpBacklinks = computeCollectionBacklinks(
    { scope: 'personal', personalId: 'C#', title: 'C#' },
    items,
  );
  assert.deepEqual(
    cSharpBacklinks.map((i) => i.personalId),
    ['lang-guide'],
  );
});

test('scanDocLinks scans wikilinks, note:// marks, and external links while skipping code', () => {
  const doc = {
    type: 'doc',
    content: [
      {
        type: 'paragraph',
        content: [
          { type: 'text', text: 'See [[projects/roadmap|Q1]] and ' },
          {
            type: 'text',
            text: 'Spec',
            marks: [{ type: 'link', attrs: { href: 'note://team/spec#intro' } }],
          },
          { type: 'text', text: ' or ' },
          {
            type: 'text',
            text: 'Docs',
            marks: [{ type: 'link', attrs: { href: 'https://example.com' } }],
          },
          {
            type: 'text',
            text: '[[IgnoredInCode]]',
            marks: [{ type: 'code' }],
          },
        ],
      },
      {
        type: 'codeBlock',
        content: [{ type: 'text', text: '[[IgnoredInCodeBlock]]' }],
      },
    ],
  };

  const scanned = scanDocLinks(doc);
  assert.equal(scanned.noteLinks.length, 2);
  assert.equal(scanned.noteLinks[0].kind, 'wikilink');
  assert.equal(scanned.noteLinks[0].target, 'projects/roadmap');
  assert.equal(scanned.noteLinks[0].label, 'Q1');
  assert.equal(scanned.noteLinks[1].kind, 'note-uri');
  assert.equal(scanned.noteLinks[1].target, 'team/spec');
  assert.equal(scanned.noteLinks[1].label, 'Spec');
  assert.equal(scanned.externalLinks.length, 1);
  assert.equal(scanned.externalLinks[0].href, 'https://example.com');

  assert.equal(
    findInlineNoteLinkAtPos(scanned.noteLinks, scanned.noteLinks[0].from + 2)?.target,
    'projects/roadmap',
  );
  assert.equal(
    findExternalLinkInSpans(scanned.externalLinks, scanned.externalLinks[0].from + 1)?.href,
    'https://example.com',
  );

  const k1 = stableLinkChipKey(scanned.noteLinks[0], 0, 'resolved:personal:projects/roadmap');
  const k2 = stableLinkChipKey(scanned.noteLinks[0], 0, 'ambiguous:2');
  assert.notEqual(k1, k2);
  assert.ok(
    noteLinkDecorationSignature(scanned.noteLinks, ['resolved:a', 'missing']).includes(
      'projects/roadmap',
    ),
  );
});

test('planCreateNoteFromLinkTarget preserves explicitId, anchors wikilink targets, and rejects invalid note:// or folder paths', () => {
  assert.deepEqual(planCreateNoteFromLinkTarget('note://projects/q2-plan', 'Q2 Plan', 'note-uri'), {
    title: 'Q2 Plan',
    folder: 'projects',
    explicitId: 'projects/q2-plan',
  });
  assert.deepEqual(planCreateNoteFromLinkTarget('projects/new-idea', undefined, 'wikilink'), {
    title: 'new-idea',
    folder: 'projects',
    explicitId: 'projects/new-idea',
  });
  assert.deepEqual(
    planCreateNoteFromLinkTarget('projects/new-idea', 'New Idea Alias', 'wikilink'),
    {
      title: 'New Idea Alias',
      folder: 'projects',
      explicitId: 'projects/new-idea',
    },
  );
  assert.deepEqual(planCreateNoteFromLinkTarget('roadmap', '路线图', 'wikilink'), {
    title: '路线图',
    explicitId: 'roadmap',
  });
  assert.deepEqual(planCreateNoteFromLinkTarget('What? Why!', 'Short Alias', 'wikilink'), {
    title: 'What? Why!',
  });
  assert.equal(planCreateNoteFromLinkTarget('assets/forbidden', 'Forbidden', 'note-uri'), null);
  assert.equal(planCreateNoteFromLinkTarget('assets/forbidden', 'Forbidden', 'wikilink'), null);
  assert.equal(planCreateNoteFromLinkTarget('../escape', 'Escape', 'note-uri'), null);
  assert.equal(planCreateNoteFromLinkTarget('   '), null);

  // Multi-byte UTF-8 total id length must enforce the 512-byte Host ceiling (not UTF-16 code units).
  const seg40Cjk = '中'.repeat(40);
  const over512Bytes = `${seg40Cjk}/${seg40Cjk}/${seg40Cjk}/${seg40Cjk}/${seg40Cjk}`;
  assert.equal(
    planCreateNoteFromLinkTarget(`note://${over512Bytes}`, 'Too Long', 'note-uri'),
    null,
  );

  const within512Bytes = `${seg40Cjk}/${seg40Cjk}/${seg40Cjk}/${seg40Cjk}`;
  assert.deepEqual(
    planCreateNoteFromLinkTarget(`note://${within512Bytes}`, 'Within Limit', 'note-uri'),
    {
      title: 'Within Limit',
      folder: `${seg40Cjk}/${seg40Cjk}/${seg40Cjk}`,
      explicitId: within512Bytes,
    },
  );
});

test('created notes from planCreateNoteFromLinkTarget resolve back cleanly from the original link', () => {
  const cases = [
    { raw: 'projects/new-idea', label: undefined, syntax: 'wikilink' },
    { raw: 'projects/new-idea', label: 'Display Alias', syntax: 'wikilink' },
    { raw: 'roadmap', label: '路线图', syntax: 'wikilink' },
    { raw: 'What? Why!', label: 'Alias', syntax: 'wikilink' },
    { raw: 'note://projects/spec-v2', label: 'Spec V2', syntax: 'note-uri' },
  ];

  for (const tc of cases) {
    const plan = planCreateNoteFromLinkTarget(tc.raw, tc.label, tc.syntax);
    assert.ok(plan, tc.raw);
    const createdId = plan.explicitId ?? 'auto-generated-slug';
    const items = [
      {
        key: `personal:${createdId}`,
        scope: 'personal',
        title: plan.title,
        subtitle: plan.folder ?? 'Personal note',
        personalId: createdId,
        links: [],
        linkRefs: [],
      },
    ];
    const resolved = resolveNoteLink(
      tc.raw,
      items,
      tc.syntax === 'note-uri' ? 'note_uri' : 'wikilink',
    );
    assert.equal(resolved.kind, 'resolved', tc.raw);
    assert.equal(resolved.item.personalId, createdId, tc.raw);
  }
});

test('scanDocLinks preserves exact ProseMirror positions across empty blocks and merges styled note-uri runs', () => {
  const doc = {
    type: 'doc',
    content: [
      { type: 'paragraph' },
      { type: 'heading', attrs: { level: 2 } },
      {
        type: 'paragraph',
        content: [
          { type: 'text', text: 'Before ' },
          { type: 'hardBreak' },
          { type: 'text', text: '[[target]]' },
        ],
      },
      { type: 'horizontalRule' },
      {
        type: 'table',
        content: [
          {
            type: 'tableRow',
            content: [
              { type: 'tableCell' },
              {
                type: 'tableCell',
                content: [
                  {
                    type: 'paragraph',
                    content: [
                      {
                        type: 'text',
                        text: 'Bold ',
                        marks: [
                          { type: 'bold' },
                          { type: 'link', attrs: { href: 'note://projects/roadmap' } },
                        ],
                      },
                      {
                        type: 'text',
                        text: 'Italic',
                        marks: [
                          { type: 'italic' },
                          { type: 'link', attrs: { href: 'note://projects/roadmap' } },
                        ],
                      },
                      { type: 'text', text: ' and ' },
                      {
                        type: 'text',
                        text: 'Ext',
                        marks: [
                          { type: 'bold' },
                          { type: 'link', attrs: { href: 'https://example.com/a' } },
                        ],
                      },
                      {
                        type: 'text',
                        text: 'Link',
                        marks: [{ type: 'link', attrs: { href: 'https://example.com/a' } }],
                      },
                    ],
                  },
                ],
              },
            ],
          },
        ],
      },
    ],
  };

  // Position audit:
  // 0..2: empty paragraph (nodeSize 2)
  // 2..4: empty heading (nodeSize 2)
  // 4: open paragraph -> 5..12 "Before " (7) -> 12..13 hardBreak (1) -> 13..23 "[[target]]" (10) -> 24 close paragraph
  // 24..25: horizontalRule (nodeSize 1)
  // 25: open table -> 26: open tableRow -> 27..29: empty tableCell (nodeSize 2) -> 29: open tableCell -> 30: open paragraph
  // 31..36 "Bold " (5) + 36..42 "Italic" (6) => merged note-uri span 31..42
  // 42..47 " and " (5)
  // 47..50 "Ext" (3) + 50..54 "Link" (4) => merged external span 47..54
  const scanned = scanDocLinks(doc);
  assert.equal(scanned.noteLinks.length, 2);
  assert.equal(scanned.noteLinks[0].kind, 'wikilink');
  assert.equal(scanned.noteLinks[0].from, 13);
  assert.equal(scanned.noteLinks[0].to, 23);

  assert.equal(scanned.noteLinks[1].kind, 'note-uri');
  assert.equal(scanned.noteLinks[1].target, 'projects/roadmap');
  assert.equal(scanned.noteLinks[1].label, 'Bold Italic');
  assert.equal(scanned.noteLinks[1].from, 31);
  assert.equal(scanned.noteLinks[1].to, 42);

  assert.equal(scanned.externalLinks.length, 1);
  assert.equal(scanned.externalLinks[0].href, 'https://example.com/a');
  assert.equal(scanned.externalLinks[0].label, 'ExtLink');
  assert.equal(scanned.externalLinks[0].from, 47);
  assert.equal(scanned.externalLinks[0].to, 54);
});

test('createNoteLinkIndex matches Host priority and supports workspace-only backlinks filtering', () => {
  const items = [
    {
      key: 'personal:n-1',
      scope: 'personal',
      title: 'Roadmap',
      subtitle: 'Personal note',
      personalId: 'n-1',
      links: [],
      linkRefs: [],
    },
    {
      key: 'workspace:Roadmap.md',
      scope: 'workspace',
      title: 'Roadmap',
      subtitle: 'Roadmap.md',
      workspaceLabel: 'Roadmap.md',
      links: [],
      linkRefs: [],
    },
    {
      key: 'personal:source-p',
      scope: 'personal',
      title: 'Personal Source',
      subtitle: 'Personal note',
      personalId: 'source-p',
      links: ['Roadmap'],
      linkRefs: [{ syntax: 'wikilink', target: 'Roadmap' }],
    },
    {
      key: 'workspace:notes/source-w.md',
      scope: 'workspace',
      title: 'Workspace Source',
      subtitle: 'notes/source-w.md',
      workspaceLabel: 'notes/source-w.md',
      links: ['Roadmap#quarter'],
      linkRefs: [{ syntax: 'wikilink', target: 'Roadmap' }],
    },
  ];

  const index = createNoteLinkIndex(items);
  // Personal title wins over workspace path "Roadmap.md" so UI and Host share one rule.
  const resolved = resolveNoteLinkWithIndex(index, 'Roadmap', 'wikilink');
  assert.equal(resolved.kind, 'resolved');
  assert.equal(resolved.item.key, 'personal:n-1');
  assert.equal(resolved.matchedBy, 'title');

  // Anchor stripping inside resolver also matches Host.
  const withAnchor = resolveNoteLinkWithIndex(index, 'Roadmap#quarter', 'wikilink');
  assert.equal(withAnchor.kind, 'resolved');
  assert.equal(withAnchor.item.key, 'personal:n-1');

  const workspaceOnly = computeCollectionBacklinks(
    { scope: 'personal', personalId: 'n-1', title: 'Roadmap' },
    items,
    { scopeFilter: 'workspace', index },
  );
  assert.deepEqual(
    workspaceOnly.map((item) => item.key),
    ['workspace:notes/source-w.md'],
  );

  const all = computeCollectionBacklinks(
    { scope: 'personal', personalId: 'n-1', title: 'Roadmap' },
    items,
    { scopeFilter: 'all', index },
  );
  assert.deepEqual(
    all.map((item) => item.key),
    ['personal:source-p', 'workspace:notes/source-w.md'],
  );
});

test('computeCollectionBacklinks preserves link syntax so missing note:// URIs never misattribute as title backlinks', () => {
  const sourceMarkdown = 'See [Foo](note://MyTitle) and [Valid](note://projects/real-id).';
  const sourceRefs = extractNoteLinks(sourceMarkdown);
  const items = [
    {
      key: 'personal:projects/title-holder',
      scope: 'personal',
      title: 'MyTitle',
      subtitle: 'projects',
      personalId: 'projects/title-holder',
      links: [],
      linkRefs: [],
    },
    {
      key: 'workspace:docs/MyTitle.md',
      scope: 'workspace',
      title: 'MyTitle',
      subtitle: 'docs/MyTitle.md',
      workspaceLabel: 'docs/MyTitle.md',
      links: [],
      linkRefs: [],
    },
    {
      key: 'personal:projects/real-id',
      scope: 'personal',
      title: 'Real Target',
      subtitle: 'projects',
      personalId: 'projects/real-id',
      links: [],
      linkRefs: [],
    },
    {
      key: 'workspace:notes/source.md',
      scope: 'workspace',
      title: 'Source Doc',
      subtitle: 'notes/source.md',
      workspaceLabel: 'notes/source.md',
      links: extractAllNoteLinks(sourceMarkdown),
      linkRefs: sourceRefs,
    },
  ];

  assert.deepEqual(
    computeCollectionBacklinks(
      { scope: 'personal', personalId: 'projects/title-holder', title: 'MyTitle' },
      items,
    ),
    [],
  );
  assert.deepEqual(
    computeCollectionBacklinks(
      { scope: 'workspace', workspaceLabel: 'docs/MyTitle.md', title: 'MyTitle' },
      items,
    ),
    [],
  );

  assert.deepEqual(
    computeCollectionBacklinks(
      { scope: 'personal', personalId: 'projects/real-id', title: 'Real Target' },
      items,
    ).map((i) => i.key),
    ['workspace:notes/source.md'],
  );
});

test('extractNoteLinks and scanDocLinks stay linear on unclosed and nested [[ inputs', () => {
  const unclosed = '[['.repeat(40_000);
  assert.deepEqual(extractNoteLinks(unclosed), []);
  assert.deepEqual(
    scanDocLinks({
      type: 'doc',
      content: [{ type: 'paragraph', content: [{ type: 'text', text: unclosed }] }],
    }).noteLinks,
    [],
  );

  const nestedWithValid = `${'[['.repeat(40_000)}valid]] and [Note](note://projects/ok)`;
  assert.deepEqual(extractNoteLinks(nestedWithValid), [
    { syntax: 'wikilink', target: 'valid' },
    { syntax: 'note_uri', target: 'projects/ok' },
  ]);
  const scanned = scanDocLinks({
    type: 'doc',
    content: [
      {
        type: 'paragraph',
        content: [{ type: 'text', text: `${'[['.repeat(40_000)}valid]]` }],
      },
    ],
  });
  assert.equal(scanned.noteLinks.length, 1);
  assert.equal(scanned.noteLinks[0].target, 'valid');
});
