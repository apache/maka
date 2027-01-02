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
  extractDocumentTitle,
  extractFrontmatterStatus,
  parseFrontmatterMeta,
  splitFrontmatter,
  updateFrontmatterPriority,
  updateFrontmatterStatus,
  updateFrontmatterTags,
} from './ui/markdownCodec.ts';
import {
  buildNoteSessionPrompt,
  canAccessWorkspaceNotes,
  clearNoteFilters,
  resolveNotesStageRoute,
  countActiveNoteFilters,
  createWorkspaceMarkdownCache,
  DEFAULT_NOTE_FILTER_STATE,
  extractNoteFilterFacets,
  filterAndSortNotes,
  formatPriorityBadge,
  hasActiveMetadataFilter,
  isNotesFolderCollapsed,
  noteFilterSignature,
  normalizeNotePriority,
  normalizeNoteStatus,
  normalizeNoteTag,
  revealNotesFolderPath,
  searchPersonalNotes,
  toggleFolderPath,
  prioritySortRank,
  truncateCodePoints,
  upsertWorkspaceMarkdownEntry,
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

test('extractNoteFilterFacets hides filter bars when notes have no explicit metadata', () => {
  const plainNotes = [
    { id: 'n1', title: 'Plain A', status: '', tags: [], updatedAt: 100 },
    { id: 'n2', title: 'Plain B', status: null, tags: [], priority: null, updatedAt: 200 },
    { id: 'n3', title: 'Plain C', status: undefined, tags: [], updatedAt: 300 },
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
    { id: '7', title: 'G', status: 'todo', tags: [], updatedAt: 70 },
    { id: '8', title: 'H (plain)', status: '', tags: [], updatedAt: 80 },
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

test('personal search limits matches, not candidates, without changing their order', () => {
  const notes = [
    { title: 'No match', tags: [] },
    { title: 'Roadmap', tags: ['PLAN'] },
    { title: 'Later', tags: [], content: 'weekend plans' },
    { title: 'Planning', tags: [] },
  ];
  assert.deepEqual(searchPersonalNotes(notes, ' Plan ', 2), [notes[1], notes[2]]);
  assert.deepEqual(searchPersonalNotes(notes, 'plan'), notes.slice(1));
  assert.deepEqual(searchPersonalNotes(notes, 'planning', 2), [notes[3]]);
  assert.deepEqual(searchPersonalNotes(notes, '  ', 2), notes.slice(0, 2));
  assert.deepEqual(searchPersonalNotes(notes, 'plan', 0), []);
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
  assert.equal(hasActiveMetadataFilter(clearedAll), false);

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

test('empty status notes never match explicit To Do filter', () => {
  const notes = [
    { id: 'done-1', title: 'Done Note', status: 'done', tags: [], updatedAt: 10 },
    { id: 'todo-explicit', title: 'Real To Do', status: 'todo', tags: [], updatedAt: 20 },
    { id: 'plain-note', title: 'Plain Note', status: '', tags: [], updatedAt: 30 },
  ];
  const todoMatches = filterAndSortNotes(notes, { ...DEFAULT_NOTE_FILTER_STATE, status: 'todo' });
  assert.deepEqual(
    todoMatches.map((n) => n.id),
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

test('editing quoted property keys updates the existing entry without adding a duplicate', () => {
  const note =
    '\uFEFF---\r\n"status": todo # keep\r\n' +
    '"Title": Plan # keep\r\n' +
    "'priority': low\r\n" +
    '"Tags": [ux]\r\nmeta:\r\n  "status": nested\r\n  "title": nested\r\n...\r\n# Body\r\n';
  const edited = updateFrontmatterStatus(note, 'done');
  assert.equal(edited, note.replace('todo', 'done'));
  assert.equal(extractDocumentTitle(edited), 'Plan');
  assert.equal(extractDocumentTitle(note.replace('"Title"', "'title'")), 'Plan');
  assert.equal(updateFrontmatterPriority(note, 'medium'), note.replace('low', 'medium'));
  assert.equal(updateFrontmatterTags(note, ['ux', 'new']), note.replace('[ux]', '[ux, new]'));
  assert.equal(extractFrontmatterStatus(note), 'todo');
  const meta = parseFrontmatterMeta(note);
  assert.equal(meta.title, 'Plan');
  assert.equal(meta.priority, 'low');
  assert.deepEqual(meta.tags, ['ux']);

  const duplicate = "---\nstatus: todo\n'status': done\n---\n";
  assert.equal(updateFrontmatterStatus(duplicate, 'draft'), "---\n'status': draft\n---\n");
  assert.equal(updateFrontmatterStatus(duplicate, null), '---\n---\n');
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

test('unclosed quotes never swallow later fields, empty-value inline comments keep space, and priority/tags share top-level logic', () => {
  // Malformed unclosed quote degrades to single-line span and preserves all later fields
  const unclosedDouble = '---\nstatus: "unclosed\ntitle: KeepMe\ntags: [a]\n---\n# Body';
  assert.equal(
    updateFrontmatterStatus(unclosedDouble, 'done'),
    '---\nstatus: done\ntitle: KeepMe\ntags: [a]\n---\n# Body',
  );

  const unclosedSingle = "---\nstatus: 'unclosed\npriority: high\n---\n# Body";
  assert.equal(
    updateFrontmatterStatus(unclosedSingle, 'idea'),
    '---\nstatus: idea\npriority: high\n---\n# Body',
  );

  // Empty value with inline comment preserves a separating space
  const emptyInlineComment = '---\nstatus: # pending\npriority: # soon\n---\n# Body';
  assert.equal(
    updateFrontmatterStatus(emptyInlineComment, 'done'),
    '---\nstatus: done # pending\npriority: # soon\n---\n# Body',
  );
  assert.equal(
    updateFrontmatterPriority(emptyInlineComment, 'high'),
    '---\nstatus: # pending\npriority: high # soon\n---\n# Body',
  );

  // Unified top-level parsing ignores nested keys and preserves BOM + ... closing delimiter
  const nestedBomDots = '\uFEFF---\nmeta:\n  priority: nested\n  tags: [nested]\n...\n# Body';
  const meta = parseFrontmatterMeta(nestedBomDots);
  assert.equal(meta.priority, undefined);
  assert.deepEqual(meta.tags, []);
  assert.equal(
    updateFrontmatterPriority(nestedBomDots, 'P0'),
    '\uFEFF---\nmeta:\n  priority: nested\n  tags: [nested]\npriority: P0\n...\n# Body',
  );
  assert.equal(
    updateFrontmatterTags(nestedBomDots, ['ux', 'pool']),
    '\uFEFF---\nmeta:\n  priority: nested\n  tags: [nested]\ntags: [ux, pool]\n...\n# Body',
  );
});

test('truncateCodePoints and buildNoteSessionPrompt never split UTF-16 surrogate pairs', () => {
  const emoji = '🚀';
  assert.equal(emoji.length, 2);
  const boundary = 'a'.repeat(399) + emoji + 'z';
  const cut = truncateCodePoints(boundary, 400);
  assert.equal(cut, 'a'.repeat(399) + emoji);
  // Verify no lone surrogate exists in output
  assert.equal(cut.isWellFormed(), true);

  const payload = buildNoteSessionPrompt({
    title: 'Emoji Note',
    uri: 'note://emoji',
    excerpt: boundary,
    mode: 'insert',
    promptText: 'Refer to note',
  });
  assert.equal(payload.quotes[0].text, 'a'.repeat(399) + emoji);
  assert.equal(payload.quotes[0].text.isWellFormed(), true);
});

test('unclosed quote never crosses unindented top-level fields even when later fields contain quotes', () => {
  const broken = '---\nstatus: "draft\nowner: Alice\ntitle: "Keep me"\ntags: [重要]\n---\n# Body';
  const updatedStatus = updateFrontmatterStatus(broken, 'done');
  assert.equal(
    updatedStatus,
    '---\nstatus: done\nowner: Alice\ntitle: "Keep me"\ntags: [重要]\n---\n# Body',
  );
  const updatedPriority = updateFrontmatterPriority(updatedStatus, 'P0');
  assert.equal(
    updatedPriority,
    '---\nstatus: done\nowner: Alice\ntitle: "Keep me"\ntags: [重要]\npriority: P0\n---\n# Body',
  );
  const parsed = parseFrontmatterMeta(updatedPriority);
  assert.equal(parsed.title, 'Keep me');
  assert.equal(parsed.priority, 'P0');
  assert.deepEqual(parsed.tags, ['重要']);
});

test('editing multiline flow tags replaces the whole list without changing adjacent fields', () => {
  const end = 'priority: high\r\n---\r\n# Body\r\n';
  const raw = '---\r\ntags: [alpha,\r\n  beta]\r\n' + end;
  const { tags } = parseFrontmatterMeta(raw);
  assert.equal(
    updateFrontmatterTags(raw, [...tags, 'gamma']),
    '---\r\ntags: [alpha, beta, gamma]\r\n' + end,
  );
  assert.deepEqual(tags, ['alpha', 'beta']);
  assert.equal(updateFrontmatterTags(raw, []), '---\r\n' + end);
});

test('multiline flow tags respect quotes, comments and the next top-level field', () => {
  const raw = '---\ntags: [alpha, # ]\n  # keep\n  \'a, b\',\n  "x # ]"] # tags\n---\nBody';
  assert.deepEqual(parseFrontmatterMeta(raw).tags, ['alpha', 'a, b', 'x # ]']);
  assert.equal(
    updateFrontmatterTags(raw, ['beta']),
    '---\ntags: [beta] # ]\n  # keep\n# tags\n---\nBody',
  );
  const nested = '---\ntags:\n  ["a]\n  #b",\n  beta\n]\n---\nBody';
  assert.deepEqual(parseFrontmatterMeta(nested).tags, ['a] #b', 'beta']);
  assert.equal(updateFrontmatterTags(nested, ['beta']), '---\ntags: [beta]\n---\nBody');
  const broken = '---\ntags: [alpha,\npriority: [high]\n---\nBody';
  assert.equal(updateFrontmatterTags(broken, ['beta']), broken);
});

test('flow tags distinguish literal quotes and hashes from syntax', () => {
  for (const [list, expected] of [
    ['[#todo, work]', ['#todo', 'work']],
    ['[ # keep\n  alpha]', ['alpha']],
    ['["a\\\\b", "x\\"y"]', ['a\\b', 'x"y']],
    ["[alpha, the '90s]", ['alpha', "the '90s"]],
    ["[alpha,\n  Class of '24, beta] # keep", ['alpha', "Class of '24", 'beta']],
  ]) {
    const raw = '---\ntags: ' + list + '\n---\nBody';
    assert.deepEqual(parseFrontmatterMeta(raw).tags, expected);
    const edited = updateFrontmatterTags(raw, [...expected, 'gamma']);
    assert.deepEqual(parseFrontmatterMeta(edited).tags, [...expected, 'gamma']);
    if (list.includes('# keep')) assert.match(edited, /# keep/);
  }
});

for (const list of [
  '[alpha,\n  [beta, delta]\n]',
  '[alpha, [beta]',
  '["alpha\n# [done"]',
  '["alpha\n] done"]',
  '["proj\\\n  ect", proj ect]',
  '["\\u4e2d\\u6587",\n  beta]',
  '[broken,',
]) {
  test('incomplete or unsupported tag lists prevent edits but keep other tags: ' + list, () => {
    const raw = '---\ntags: [alpha,\n  beta]\nTags: ' + list + '\npriority: high\n---\nBody';
    assert.equal(updateFrontmatterTags(raw, ['gamma']), raw);
    assert.equal(updateFrontmatterTags(raw, []), raw);
    assert.deepEqual(parseFrontmatterMeta(raw).tags, ['alpha', 'beta']);
  });
}

test('editing block tags across comments preserves the comments and the rest of the note', () => {
  const start = '\uFEFF---\r\ntitle: Keep\r\n';
  const end = 'priority: high\r\n...\r\n# Body\r\n';
  const raw = start + 'tags:\r\n  # first\r\n  - ux\r\n\r\n# keep\r\n  - pool\r\n' + end;
  const rest = '  # first\r\n# keep\r\n' + end;
  const { tags } = parseFrontmatterMeta(raw);
  assert.equal(
    updateFrontmatterTags(raw, [...tags, 'new']),
    start + 'tags: [ux, pool, new]\r\n' + rest,
  );
  assert.deepEqual(tags, ['ux', 'pool']);
  assert.equal(updateFrontmatterTags(raw, ['pool']), start + 'tags: [pool]\r\n' + rest);
  assert.equal(updateFrontmatterTags(raw, []), start + rest);
});

test('clearing priority keeps an indented comment out of a literal status', () => {
  const start = '---\nstatus: |-\n  done\n';
  const source = start + 'priority: high\n  # keep\n---\nBody\n';
  const cleared = updateFrontmatterPriority(source, null);
  assert.equal(extractFrontmatterStatus(cleared), 'done');
  assert.equal(cleared, start + '# keep\n---\nBody\n');
});

test('clearing status keeps a comment after a blank line out of a folded title', () => {
  const start = '\uFEFF---\r\ntitle: >2- # heading\r\n  Plan\r\n';
  const end = '  # keep\r\n...\r\nBody\r\n';
  const source = start + 'status: done\r\n\r\n' + end;
  const cleared = updateFrontmatterStatus(source, null);
  assert.equal(parseFrontmatterMeta(cleared).title, 'Plan');
  assert.equal(cleared, start + '\r\n# keep\r\n...\r\nBody\r\n');
  assert.equal(updateFrontmatterStatus(source, 'todo'), source.replace('done', 'todo'));
  assert.equal(
    updateFrontmatterStatus('---\ntitle: Plan\nstatus: done\n  # keep\n---\n', null),
    '---\ntitle: Plan\n  # keep\n---\n',
  );
});

test('clearing status respects quoted keys and nested block scalar boundaries', () => {
  const end = '    # keep\n---\nBody\n';
  for (const prefix of [
    '"draft:title": |-\n  Plan\n',
    'meta:\n  title: |-\n    Plan\n',
    'meta:\n  - |-\n    Plan\n',
  ]) {
    const start = '---\n' + prefix;
    assert.equal(
      updateFrontmatterStatus(start + 'status: done\n' + end, null),
      start + end.trimStart(),
    );
  }
  const start = '---\nmeta:\n  title: |-\n    Plan\n  author: Zara\n';
  assert.equal(updateFrontmatterStatus(start + 'status: done\n' + end, null), start + end);
});

test('clearing tags keeps standalone comments out of preceding block scalars', () => {
  for (const [key, header, value] of [
    ['status', '|-', 'done'],
    ['title', '>-', 'Plan'],
  ]) {
    const start = `---\r\n${key}: ${header}\r\n  ${value}\r\n`;
    const end = 'priority: high\r\n  # other\r\n---\r\nBody\r\n';
    const raw = start + 'tags:\r\n  - alpha\r\n  # keep\r\n  - beta\r\n' + end;
    const last = updateFrontmatterTags(raw, ['beta']);
    assert.equal(last, start + 'tags: [beta]\r\n  # keep\r\n' + end);
    for (const source of [raw, last]) {
      const cleared = updateFrontmatterTags(source, []);
      assert.equal(parseFrontmatterMeta(cleared)[key], value);
      assert.equal(cleared, start + '# keep\r\n' + end);
    }
  }
});

test('quoted inline tags containing " # " and "," round-trip losslessly across parse and update', () => {
  const withHash = '---\ntags: [ux, "x # y"] # keep comment\n---\n# Body';
  assert.deepEqual(parseFrontmatterMeta(withHash).tags, ['ux', 'x # y']);
  const added = updateFrontmatterTags(withHash, ['ux', 'x # y', 'a,b', '中文']);
  assert.equal(added, '---\ntags: [ux, "x # y", "a,b", 中文] # keep comment\n---\n# Body');
  assert.deepEqual(parseFrontmatterMeta(added).tags, ['ux', 'x # y', 'a,b', '中文']);

  const removed = updateFrontmatterTags(added, ['a,b', '中文']);
  assert.equal(removed, '---\ntags: ["a,b", 中文] # keep comment\n---\n# Body');
  assert.deepEqual(parseFrontmatterMeta(removed).tags, ['a,b', '中文']);

  // Quoted "null" / '~' stay explicit tags and survive updates; unquoted null / ~ remain empty.
  const quotedNull = '---\ntags: "null"\n---\n# Body';
  assert.deepEqual(parseFrontmatterMeta(quotedNull).tags, ['null']);
  const appendedNull = updateFrontmatterTags(quotedNull, [
    ...parseFrontmatterMeta(quotedNull).tags,
    'ux',
  ]);
  assert.equal(appendedNull, '---\ntags: ["null", ux]\n---\n# Body');
  assert.deepEqual(parseFrontmatterMeta(appendedNull).tags, ['null', 'ux']);

  const quotedTilde = "---\ntags: '~'\n---\n# Body";
  assert.deepEqual(parseFrontmatterMeta(quotedTilde).tags, ['~']);
  const appendedTilde = updateFrontmatterTags(quotedTilde, [
    ...parseFrontmatterMeta(quotedTilde).tags,
    'pool',
  ]);
  assert.equal(appendedTilde, '---\ntags: ["~", pool]\n---\n# Body');
  assert.deepEqual(parseFrontmatterMeta(appendedTilde).tags, ['~', 'pool']);

  assert.deepEqual(parseFrontmatterMeta('---\ntags: null\n---\n# Body').tags, []);
  assert.deepEqual(parseFrontmatterMeta('---\ntags: ~\n---\n# Body').tags, []);
});

test('expired workspace indexes release inactive sessions without dropping fresh or in-flight edits', async (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'] });
  const cache = createWorkspaceMarkdownCache();
  const scan = async () => [{ label: 'a.md' }];
  await cache.getOrScan('inactive', scan);
  await cache.getOrScan('reopened', scan);
  t.mock.timers.tick(10_000);
  cache.invalidate('reopened');
  await cache.getOrScan('reopened', scan);
  let finish;
  const pending = cache.getOrScan(
    'busy',
    () =>
      new Promise((resolve) => {
        finish = resolve;
      }),
  );
  t.mock.timers.tick(5_000);
  const edit = { label: 'new.md' };
  assert.equal(cache.applyIncrementalUpdate('inactive', edit), null);
  assert.deepEqual(cache.applyIncrementalUpdate('reopened', edit), [{ label: 'a.md' }, edit]);
  t.mock.timers.tick(10_000);
  assert.equal(cache.applyIncrementalUpdate('reopened', edit), null);
  cache.applyIncrementalUpdate('busy', edit);
  finish([]);
  assert.deepEqual(await pending, [edit]);
  cache.invalidate();
});

test('workspace Markdown cache supports O(1) incremental updates without racing in-flight scans', async (t) => {
  let now = 1_000;
  const cache = createWorkspaceMarkdownCache(15_000, () => now);
  t.after(() => cache.invalidate());
  let scanCalls = 0;

  // 1. Seed cache via initial scan, then incrementally update one file with zero rescan.
  const initial = await cache.getOrScan('s1', async () => {
    scanCalls += 1;
    return [
      { label: 'a.md', title: 'Old A', rawStatus: null },
      { label: 'b.md', title: 'B', rawStatus: 'idea' },
    ];
  });
  assert.equal(scanCalls, 1);
  assert.equal(initial[0].rawStatus, null);

  // Incremental save at t=11s updates the entry in place without extending TTL past t=16s.
  now += 10_000;
  const afterSave = cache.applyIncrementalUpdate('s1', {
    label: 'a.md',
    title: 'New A',
    rawStatus: 'active',
  });
  assert.deepEqual(afterSave, [
    { label: 'a.md', title: 'New A', rawStatus: 'active' },
    { label: 'b.md', title: 'B', rawStatus: 'idea' },
  ]);
  // Subsequent read within original 15s TTL hits cache with zero rescan.
  const cached = await cache.getOrScan('s1', async () => {
    scanCalls += 1;
    return [];
  });
  assert.equal(scanCalls, 1);
  assert.equal(cached[0].rawStatus, 'active');

  // Advancing another 6s (total 16s since initial scan, only 6s since incremental save)
  // MUST expire TTL and trigger a fresh scan so externally created files are discovered.
  now += 6_000;
  let releaseScan;
  const scanPromise = cache.getOrScan(
    's1',
    () =>
      new Promise((resolve) => {
        releaseScan = () =>
          resolve([
            { label: 'a.md', title: 'Stale A', rawStatus: 'draft' },
            { label: 'b.md', title: 'B', rawStatus: 'idea' },
          ]);
      }),
  );
  cache.applyIncrementalUpdate('s1', {
    label: 'a.md',
    title: 'Fresh Saved A',
    rawStatus: 'done',
  });
  releaseScan();
  const merged = await scanPromise;
  assert.equal(merged[0].title, 'Fresh Saved A');
  assert.equal(merged[0].rawStatus, 'done');

  // 3. upsertWorkspaceMarkdownEntry inserts brand-new files in sorted order without mutating input.
  const added = upsertWorkspaceMarkdownEntry(merged, {
    label: 'a-new.md',
    title: 'Added',
    rawStatus: 'idea',
  });
  assert.deepEqual(
    added.map((f) => f.label),
    ['a-new.md', 'a.md', 'b.md'],
  );
  assert.equal(merged.length, 2);
});

test('canAccessWorkspaceNotes separates session ownership from workspace availability', () => {
  // Baka session owns a Stage sessionId, but its hidden home workspace must never be scanned.
  assert.equal(canAccessWorkspaceNotes('baka-session-1', false), false);
  // Root Stage (no session) cannot access workspace files even if workspaceAvailable is true.
  assert.equal(canAccessWorkspaceNotes(null, true), false);
  assert.equal(canAccessWorkspaceNotes(null, undefined), false);
  // Regular workspace sessions allow workspace Markdown access (explicit or default).
  assert.equal(canAccessWorkspaceNotes('session-1', true), true);
  assert.equal(canAccessWorkspaceNotes('session-1', undefined), true);
});

test('resolveNotesStageRoute never falls back to opening or creating personal notes for explicit file routes when workspace is hidden', () => {
  const fileParams = {
    kind: 'file',
    fileTarget: {
      sessionId: 'baka-session-1',
      path: { relative: 'report.md' },
      parent: null,
      title: 'report.md',
    },
  };

  // Hidden-workspace session (Baka) receiving an explicit file route returns blocked-file, never default-personal.
  assert.deepEqual(
    resolveNotesStageRoute(fileParams, { workspaceAllowed: false, hasCurrentDoc: false }),
    { kind: 'blocked-file' },
  );
  // Regular workspace session opens the workspace file normally.
  assert.deepEqual(
    resolveNotesStageRoute(fileParams, { workspaceAllowed: true, hasCurrentDoc: false }),
    { kind: 'workspace-file' },
  );
  // Personal note URIs and explicit personal routes keep working in Baka.
  assert.deepEqual(
    resolveNotesStageRoute(
      { uri: 'note://daily/2026-12-19' },
      { workspaceAllowed: false, hasCurrentDoc: false },
    ),
    { kind: 'personal-uri', uri: 'note://daily/2026-12-19' },
  );
  assert.deepEqual(
    resolveNotesStageRoute(
      { kind: 'personal', noteId: 'daily/2026-12-19' },
      { workspaceAllowed: false, hasCurrentDoc: false },
    ),
    { kind: 'personal-id', noteId: 'daily/2026-12-19' },
  );
  // Empty params open default personal note only when no document is loaded yet.
  assert.deepEqual(
    resolveNotesStageRoute(undefined, { workspaceAllowed: false, hasCurrentDoc: false }),
    { kind: 'default-personal' },
  );
  assert.deepEqual(
    resolveNotesStageRoute(undefined, { workspaceAllowed: false, hasCurrentDoc: true }),
    { kind: 'noop' },
  );
});

test('filtered folder collapse state stays isolated from regular folder state and resets on filter changes', () => {
  const regular = new Set(['archive']);
  let filteredCollapsed = new Set();

  // While filtering, folders start expanded even if collapsed in regular mode.
  assert.equal(
    isNotesFolderCollapsed('archive', {
      filtered: true,
      defaultCollapsed: false,
      regular,
      filteredCollapsed,
    }),
    false,
  );
  assert.equal(
    isNotesFolderCollapsed('work', {
      filtered: true,
      defaultCollapsed: true,
      regular,
      filteredCollapsed,
    }),
    false,
  );

  // Collapsing "work" during filtering provides immediate feedback without mutating regular state.
  filteredCollapsed = toggleFolderPath(filteredCollapsed, 'work');
  assert.equal(
    isNotesFolderCollapsed('work', {
      filtered: true,
      defaultCollapsed: false,
      regular,
      filteredCollapsed,
    }),
    true,
  );
  // Exiting filter restores original regular state: "work" stays expanded, "archive" stays collapsed.
  assert.equal(
    isNotesFolderCollapsed('work', {
      filtered: false,
      defaultCollapsed: false,
      regular,
      filteredCollapsed,
    }),
    false,
  );
  assert.equal(
    isNotesFolderCollapsed('archive', {
      filtered: false,
      defaultCollapsed: false,
      regular,
      filteredCollapsed,
    }),
    true,
  );

  // Filter signature tracks query/status/priority/tag changes while ignoring sort order changes.
  const base = { ...DEFAULT_NOTE_FILTER_STATE, query: 'alpha', tag: 'UI' };
  assert.equal(
    noteFilterSignature(base),
    noteFilterSignature({ ...base, query: '  ALPHA  ', tag: 'ui', sortBy: 'title' }),
  );
  assert.notEqual(noteFilterSignature(base), noteFilterSignature({ ...base, query: 'beta' }));

  // Starting New subfolder while filtered expands only the filtered set until committed.
  const preCommit = revealNotesFolderPath(
    {
      filtered: true,
      regular: new Set(['archive', 'archive/2026']),
      filteredCollapsed: new Set(['archive', 'archive/2026']),
    },
    'archive/2026',
    { activeViewOnly: true },
  );
  assert.deepEqual([...preCommit.regular].sort(), ['archive', 'archive/2026']);
  assert.deepEqual([...preCommit.filteredCollapsed], []);

  // Committing folder creation/move expands ancestors in both regular and filtered sets.
  const committed = revealNotesFolderPath(
    {
      filtered: true,
      regular: preCommit.regular,
      filteredCollapsed: new Set(['archive']),
    },
    'archive/2026/sub',
  );
  assert.deepEqual([...committed.regular], []);
  assert.deepEqual([...committed.filteredCollapsed], []);

  assert.deepEqual(
    resolveNotesStageRoute(
      { uri: '  NOTE://projects/roadmap  ' },
      { workspaceAllowed: true, hasCurrentDoc: false },
    ),
    { kind: 'personal-uri', uri: 'NOTE://projects/roadmap' },
  );
});
