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

import test from 'node:test';
import assert from 'node:assert/strict';

import {
  extractFrontmatterStatus,
  splitFrontmatter,
  updateFrontmatterStatus,
} from './ui/markdownCodec.ts';
import {
  buildNoteSessionPrompt,
  clearNoteFilters,
  countActiveNoteFilters,
  DEFAULT_NOTE_FILTER_STATE,
  extractNoteFilterFacets,
  filterAndSortNotes,
  formatPriorityBadge,
  hasActiveMetadataFilter,
  hasActiveNoteFilter,
  normalizeNotePriority,
  normalizeNoteStatus,
  normalizeNoteTag,
  prioritySortRank,
} from './ui/noteFilters.ts';

test('normalization helpers canonicalize statuses, priorities, and tags cleanly', () => {
  assert.equal(normalizeNoteStatus('  IDEA  '), 'idea');
  assert.equal(normalizeNoteStatus('"In Progress"'), 'in-progress');
  assert.equal(normalizeNoteStatus('in_progress'), 'in-progress');
  assert.equal(normalizeNoteStatus('completed'), 'done');
  assert.equal(normalizeNoteStatus('Archive'), 'archived');
  assert.equal(normalizeNoteStatus('Active'), 'active');
  assert.equal(normalizeNoteStatus('Draft'), 'draft');
  assert.equal(normalizeNoteStatus('To Do'), 'todo');
  assert.equal(normalizeNoteStatus('needs-review'), 'needs-review');
  assert.equal(normalizeNoteStatus('   '), null);
  assert.equal(normalizeNoteStatus(undefined), null);

  assert.equal(normalizeNotePriority('P0'), 'p0');
  assert.equal(normalizeNotePriority('High'), 'high');
  assert.equal(normalizeNotePriority('med'), 'medium');
  assert.equal(normalizeNotePriority('  '), null);
  assert.equal(formatPriorityBadge('p0'), 'P0');
  assert.equal(formatPriorityBadge('high'), 'high');
  assert.ok(prioritySortRank('p0') < prioritySortRank('high'));
  assert.ok(prioritySortRank('high') < prioritySortRank('medium'));
  assert.ok(prioritySortRank('medium') < prioritySortRank('low'));
  assert.ok(prioritySortRank('low') < prioritySortRank(null));

  assert.equal(normalizeNoteTag('  #roadmap '), 'roadmap');
  assert.equal(normalizeNoteTag('"agent-ux"'), 'agent-ux');
  assert.equal(normalizeNoteTag('###'), null);
});

test('extractNoteFilterFacets hides filter bars when notes only carry implicit default status', () => {
  const plainNotes = [
    { id: 'n1', title: 'Plain A', status: 'todo', tags: [], updatedAt: 100 },
    { id: 'n2', title: 'Plain B', status: 'todo', tags: [], priority: null, updatedAt: 200 },
    {
      id: 'n3',
      title: 'Plain C',
      status: undefined,
      hasExplicitStatus: false,
      tags: [],
      updatedAt: 300,
    },
  ];
  const facets = extractNoteFilterFacets(plainNotes);
  assert.equal(facets.hasAnyMetadata, false);
  assert.deepEqual(facets.statuses, []);
  assert.deepEqual(facets.priorities, []);
  assert.deepEqual(facets.tags, []);
});

test('extractNoteFilterFacets dynamically extracts and orders workflow statuses, priorities, and tags', () => {
  const notes = [
    {
      id: '1',
      title: 'A',
      status: 'archived',
      priority: 'low',
      tags: ['ux', 'UX', 'idea-pool'],
      updatedAt: 10,
    },
    { id: '2', title: 'B', status: 'idea', priority: 'P0', tags: ['roadmap', 'ux'], updatedAt: 20 },
    { id: '3', title: 'C', status: 'active', priority: 'high', tags: ['roadmap'], updatedAt: 30 },
    { id: '4', title: 'D', status: 'draft', priority: 'medium', tags: [], updatedAt: 40 },
    { id: '5', title: 'E', status: 'done', priority: undefined, tags: ['ux'], updatedAt: 50 },
    { id: '6', title: 'F', status: 'blocked', priority: 'p2', tags: [], updatedAt: 60 },
    { id: '7', title: 'G', status: 'todo', hasExplicitStatus: true, tags: [], updatedAt: 70 },
    { id: '8', title: 'H (unhydrated plain)', status: 'todo', tags: [], updatedAt: 80 },
  ];

  const facets = extractNoteFilterFacets(notes);
  assert.equal(facets.hasAnyMetadata, true);
  assert.deepEqual(
    facets.statuses.map((s) => [s.value, s.count]),
    [
      ['idea', 1],
      ['draft', 1],
      ['todo', 1],
      ['active', 1],
      ['done', 1],
      ['archived', 1],
      ['blocked', 1],
    ],
  );
  assert.deepEqual(
    facets.priorities.map((p) => p.value),
    ['p0', 'high', 'medium', 'p2', 'low'],
  );
  assert.deepEqual(
    facets.tags.map((t) => [t.value, t.count]),
    [
      ['ux', 3],
      ['roadmap', 2],
      ['idea-pool', 1],
    ],
  );
});

test('filterAndSortNotes composes query, status, priority, tag, sorting, and clearing without mutating input', () => {
  const notes = [
    {
      id: 'idea-1',
      title: 'Beta Launch',
      status: 'idea',
      priority: 'medium',
      tags: ['product', 'q4'],
      updatedAt: 100,
    },
    {
      id: 'idea-2',
      title: 'Alpha Spec',
      status: 'idea',
      priority: 'p0',
      tags: ['Product', 'core'],
      updatedAt: 50,
    },
    {
      id: 'act-1',
      title: 'Gamma Polish',
      status: 'active',
      priority: 'high',
      tags: ['core'],
      updatedAt: 200,
    },
    {
      id: 'done-1',
      title: 'Delta Retro',
      status: 'done',
      priority: 'low',
      tags: ['product'],
      updatedAt: 300,
    },
  ];
  const snapshot = notes.map((n) => n.id);

  // Default sort: updatedAt desc
  assert.deepEqual(
    filterAndSortNotes(notes, DEFAULT_NOTE_FILTER_STATE).map((n) => n.id),
    ['done-1', 'act-1', 'idea-1', 'idea-2'],
  );

  // Sort by priority (p0 -> high -> medium -> low)
  assert.deepEqual(
    filterAndSortNotes(notes, { ...DEFAULT_NOTE_FILTER_STATE, sortBy: 'priority' }).map(
      (n) => n.id,
    ),
    ['idea-2', 'act-1', 'idea-1', 'done-1'],
  );

  // Sort by title
  assert.deepEqual(
    filterAndSortNotes(notes, { ...DEFAULT_NOTE_FILTER_STATE, sortBy: 'title' }).map((n) => n.id),
    ['idea-2', 'idea-1', 'done-1', 'act-1'],
  );

  // Combined status + tag + query
  const combined = {
    query: 'spec',
    status: 'idea',
    priority: 'p0',
    tag: '#product',
    sortBy: 'updated',
  };
  assert.equal(hasActiveMetadataFilter(combined), true);
  assert.equal(hasActiveNoteFilter(combined), true);
  assert.equal(countActiveNoteFilters(combined), 3);
  assert.deepEqual(
    filterAndSortNotes(notes, combined).map((n) => n.id),
    ['idea-2'],
  );

  // Clearing filters keeps query when requested, resets metadata & sort
  const clearedKeepQuery = clearNoteFilters(combined, { keepQuery: true });
  assert.deepEqual(clearedKeepQuery, {
    query: 'spec',
    status: null,
    priority: null,
    tag: null,
    sortBy: 'updated',
  });
  const clearedAll = clearNoteFilters(combined);
  assert.deepEqual(clearedAll, DEFAULT_NOTE_FILTER_STATE);
  assert.equal(hasActiveNoteFilter(clearedAll), false);

  // Original input untouched
  assert.deepEqual(
    notes.map((n) => n.id),
    snapshot,
  );
});

test('updateFrontmatterStatus handles no frontmatter, empty doc, empty frontmatter, and BOM safely', () => {
  // No frontmatter with body
  const plain = '# Quick Idea\n\nCapture thought here.';
  const withStatus = updateFrontmatterStatus(plain, 'idea');
  assert.equal(withStatus, '---\nstatus: idea\n---\n\n# Quick Idea\n\nCapture thought here.');
  assert.equal(extractFrontmatterStatus(withStatus), 'idea');
  assert.equal(splitFrontmatter(withStatus).body, '\n# Quick Idea\n\nCapture thought here.');

  // Clearing status when no frontmatter is a strict no-op
  assert.equal(updateFrontmatterStatus(plain, null), plain);
  assert.equal(updateFrontmatterStatus(plain, '   '), plain);

  // Completely empty document
  assert.equal(updateFrontmatterStatus('', 'draft'), '---\nstatus: draft\n---\n');

  // Document starting with UTF-8 BOM
  const withBom = '\uFEFF# Bom Title\nBody';
  const bomUpdated = updateFrontmatterStatus(withBom, 'active');
  assert.ok(bomUpdated.startsWith('\uFEFF---\nstatus: active\n---\n\n# Bom Title\nBody'));

  // Empty frontmatter with CRLF
  const emptyCrlf = '---\r\n---\r\n# Body\r\nLine 2';
  const updatedEmptyCrlf = updateFrontmatterStatus(emptyCrlf, 'draft');
  assert.equal(updatedEmptyCrlf, '---\r\nstatus: draft\r\n---\r\n# Body\r\nLine 2');
});

test('updateFrontmatterStatus preserves CRLF, comments, other fields, nested keys, and body byte-for-byte', () => {
  const crlfDoc =
    '---\r\n' +
    '# Workflow metadata\r\n' +
    'title: "Roadmap: Q4"\r\n' +
    'Status: draft # initial thought\r\n' +
    'tags:\r\n' +
    '  - ideapool\r\n' +
    '  - notes\r\n' +
    'meta:\r\n' +
    '  status: nested-do-not-touch\r\n' +
    '# status: commented-out\r\n' +
    '---\r\n' +
    '# Roadmap\r\n' +
    '\r\n' +
    '```yaml\r\n' +
    'status: inside-code-fence\r\n' +
    '```\r\n' +
    '---\r\n' +
    'Footer line.\r\n';

  assert.equal(extractFrontmatterStatus(crlfDoc), 'draft');

  const updated = updateFrontmatterStatus(crlfDoc, 'active');
  assert.equal(extractFrontmatterStatus(updated), 'active');
  // Preserves CRLF everywhere, original key casing, inline comment, other fields, comments, nested key, and exact body
  assert.equal(
    updated,
    crlfDoc.replace('Status: draft # initial thought', 'Status: active # initial thought'),
  );

  // Inserting status into CRLF frontmatter that has comments and nested status key
  const noTopStatus =
    '---\r\n' +
    '# keep comment\r\n' +
    'meta:\r\n' +
    '  status: nested-only\r\n' +
    '---\r\n' +
    'Body\r\n';
  assert.equal(extractFrontmatterStatus(noTopStatus), null);
  const inserted = updateFrontmatterStatus(noTopStatus, 'idea');
  assert.equal(
    inserted,
    '---\r\n' +
      '# keep comment\r\n' +
      'meta:\r\n' +
      '  status: nested-only\r\n' +
      'status: idea\r\n' +
      '---\r\n' +
      'Body\r\n',
  );
  assert.equal(extractFrontmatterStatus(inserted), 'idea');
});

test('updateFrontmatterStatus handles multiline values, special characters, and clearing cleanly', () => {
  // Multiline block scalar replacement must remove old continuation lines cleanly
  const multiline =
    '---\n' +
    'title: Multi\n' +
    'status: |\n' +
    '  in\n' +
    '  progress\n' +
    'priority: high\n' +
    '---\n' +
    '# Body';
  assert.equal(extractFrontmatterStatus(multiline), 'in progress');
  const replaced = updateFrontmatterStatus(multiline, 'done');
  assert.equal(replaced, '---\ntitle: Multi\nstatus: done\npriority: high\n---\n# Body');

  // Special YAML characters are safely quoted and round-trip cleanly
  const specialValues = [
    'needs: review',
    'v1 #wip',
    'quote "test"',
    'true',
    '待评审',
    'line1\nline2',
  ];
  for (const val of specialValues) {
    const doc = updateFrontmatterStatus('---\ntitle: Spec\n---\n# Body', val);
    assert.equal(
      extractFrontmatterStatus(doc),
      val,
      `round-trip failed for ${JSON.stringify(val)}`,
    );
    assert.equal(splitFrontmatter(doc).body, '# Body');
  }

  // Clearing status removes the line without leaving stray blank lines
  const lastField = '---\ntitle: Spec\nstatus: archived\n---\n# Body';
  assert.equal(updateFrontmatterStatus(lastField, null), '---\ntitle: Spec\n---\n# Body');

  const onlyField = '---\nstatus: idea\n---\n# Body';
  assert.equal(updateFrontmatterStatus(onlyField, null), '---\n---\n# Body');
});

test('buildNoteSessionPrompt produces structured quote and prompt payload with URI and bounded excerpt', () => {
  const longExcerpt = 'x'.repeat(500);
  const payload = buildNoteSessionPrompt({
    title: 'IdeaPool Design',
    uri: 'note://ideas/pool',
    revision: 'rev-42',
    excerpt: longExcerpt,
    mode: 'send',
    quoteTitle: 'Note: IdeaPool Design',
    promptText: 'Start working on note "IdeaPool Design" (note://ideas/pool).',
  });

  assert.equal(payload.mode, 'send');
  assert.equal(payload.text, 'Start working on note "IdeaPool Design" (note://ideas/pool).');
  assert.equal(payload.quotes.length, 1);
  assert.ok(payload.quotes[0].label.includes('note://ideas/pool'));
  assert.ok(payload.quotes[0].label.includes('rev-42'));
  assert.equal(payload.quotes[0].text.length, 400);

  const emptyBodyPayload = buildNoteSessionPrompt({
    title: 'Empty Idea',
    uri: 'note://empty',
    excerpt: '   ',
    mode: 'insert',
    promptText: 'Refer to note "Empty Idea" (note://empty)',
  });
  assert.equal(emptyBodyPayload.quotes[0].text, 'Empty Idea (note://empty)');
});

test('unhydrated implicit todo never matches To Do filter so plain notes never vanish on open', () => {
  const notes = [
    {
      id: 'done-1',
      title: 'Done Note',
      status: 'done',
      hasExplicitStatus: true,
      tags: [],
      updatedAt: 10,
    },
    {
      id: 'todo-explicit',
      title: 'Real To Do',
      status: 'todo',
      hasExplicitStatus: true,
      tags: [],
      updatedAt: 20,
    },
    { id: 'plain-unhydrated', title: 'Plain Note', status: 'todo', tags: [], updatedAt: 30 },
  ];
  const todoMatches = filterAndSortNotes(notes, { ...DEFAULT_NOTE_FILTER_STATE, status: 'todo' });
  assert.deepEqual(
    todoMatches.map((n) => n.id),
    ['todo-explicit'],
  );
  // After hydration sets hasExplicitStatus: false, filtering result is identical (no vanish).
  const hydratedNotes = notes.map((n) =>
    n.id === 'plain-unhydrated' ? { ...n, status: undefined, hasExplicitStatus: false } : n,
  );
  assert.deepEqual(
    filterAndSortNotes(hydratedNotes, { ...DEFAULT_NOTE_FILTER_STATE, status: 'todo' }).map(
      (n) => n.id,
    ),
    ['todo-explicit'],
  );
});

test('splitFrontmatter and updateFrontmatterStatus handle YAML ... closing delimiter without corrupting body HR', () => {
  const withDotsAndHr = '---\ntitle: Foo\n...\n\n# Body\n\n---\n\nAfter HR\n';
  const parts = splitFrontmatter(withDotsAndHr);
  assert.equal(parts.frontmatter, '---\ntitle: Foo\n...\n');
  assert.equal(parts.body, '\n# Body\n\n---\n\nAfter HR\n');

  const updatedWithHr = updateFrontmatterStatus(withDotsAndHr, 'active');
  assert.equal(
    updatedWithHr,
    '---\ntitle: Foo\nstatus: active\n...\n\n# Body\n\n---\n\nAfter HR\n',
  );
  assert.equal(extractFrontmatterStatus(updatedWithHr), 'active');

  // ... closing delimiter with no --- in body must update existing frontmatter, never prepend a second block
  const withDotsNoHr = '---\ntitle: Foo\n...\n\n# Body only\n';
  const updatedNoHr = updateFrontmatterStatus(withDotsNoHr, 'idea');
  assert.equal(updatedNoHr, '---\ntitle: Foo\nstatus: idea\n...\n\n# Body only\n');

  // Empty frontmatter closed by ...
  const emptyDots = '---\n...\n# Body\n';
  assert.equal(updateFrontmatterStatus(emptyDots, 'draft'), '---\nstatus: draft\n...\n# Body\n');
});

test('updateFrontmatterStatus handles YAML 1.2 block indicators (|2-, >2+) and multiline quoted/plain scalars cleanly', () => {
  // Indent-before-chomp block scalar (|2- and >2+)
  const blockIndentFirst = '---\nstatus: |2-\n  idea\ntitle: Foo\n---\n# Body';
  assert.equal(extractFrontmatterStatus(blockIndentFirst), 'idea');
  assert.equal(
    updateFrontmatterStatus(blockIndentFirst, 'done'),
    '---\nstatus: done\ntitle: Foo\n---\n# Body',
  );

  const foldedIndentFirst = '---\nstatus: >2+\n  in\n  progress\ntitle: Foo\n---\n# Body';
  assert.equal(extractFrontmatterStatus(foldedIndentFirst), 'in progress');
  assert.equal(
    updateFrontmatterStatus(foldedIndentFirst, 'archived'),
    '---\nstatus: archived\ntitle: Foo\n---\n# Body',
  );

  // Multiline double-quoted scalar
  const multiDouble = '---\nstatus: "in\n  progress"\ntitle: Foo\n---\n# Body';
  assert.equal(extractFrontmatterStatus(multiDouble), 'in progress');
  assert.equal(
    updateFrontmatterStatus(multiDouble, 'done'),
    '---\nstatus: done\ntitle: Foo\n---\n# Body',
  );

  // Multiline single-quoted scalar
  const multiSingle = "---\nstatus: 'in\n  progress'\ntitle: Foo\n---\n# Body";
  assert.equal(extractFrontmatterStatus(multiSingle), 'in progress');
  assert.equal(
    updateFrontmatterStatus(multiSingle, 'active'),
    '---\nstatus: active\ntitle: Foo\n---\n# Body',
  );

  // Multiline plain scalar
  const multiPlain = '---\nstatus: in\n  progress\ntitle: Foo\n---\n# Body';
  assert.equal(extractFrontmatterStatus(multiPlain), 'in progress');
  assert.equal(
    updateFrontmatterStatus(multiPlain, 'idea'),
    '---\nstatus: idea\ntitle: Foo\n---\n# Body',
  );
});

test('extractFrontmatterStatus and updateFrontmatterStatus handle YAML null, indented comments, duplicates, and spaced colons', () => {
  // Unquoted null / ~ are treated as absent, while quoted literals stay explicit strings
  assert.equal(extractFrontmatterStatus('---\nstatus: null\n---\n# Body'), null);
  assert.equal(extractFrontmatterStatus('---\nstatus: ~\n---\n# Body'), null);
  assert.equal(extractFrontmatterStatus('---\nstatus: "null"\n---\n# Body'), 'null');
  assert.equal(extractFrontmatterStatus("---\nstatus: '~'\n---\n# Body"), '~');

  // Empty status followed by indented comment must NOT treat comment as value or delete it
  const emptyWithComment = '---\nstatus:\n  # keep me\ntitle: Foo\n---\n# Body';
  assert.equal(extractFrontmatterStatus(emptyWithComment), null);
  assert.equal(
    updateFrontmatterStatus(emptyWithComment, 'idea'),
    '---\nstatus: idea\n  # keep me\ntitle: Foo\n---\n# Body',
  );

  // Duplicate status keys follow last-wins on read and deduplicate cleanly on update/clear
  const dupStatus = '---\nstatus: draft\ntitle: Foo\nstatus: done\n---\n# Body';
  assert.equal(extractFrontmatterStatus(dupStatus), 'done');
  assert.equal(
    updateFrontmatterStatus(dupStatus, 'archived'),
    '---\ntitle: Foo\nstatus: archived\n---\n# Body',
  );
  assert.equal(updateFrontmatterStatus(dupStatus, null), '---\ntitle: Foo\n---\n# Body');

  // Space before colon is recognized and updated in place
  const spacedColon = '---\nstatus : idea\ntitle: Foo\n---\n# Body';
  assert.equal(extractFrontmatterStatus(spacedColon), 'idea');
  assert.equal(
    updateFrontmatterStatus(spacedColon, 'active'),
    '---\nstatus: active\ntitle: Foo\n---\n# Body',
  );
});
