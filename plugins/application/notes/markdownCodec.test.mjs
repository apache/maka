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

import { buildNoteExportHtml, extractExportImageAssetUris } from './ui/noteExport.ts';
import {
  computeIncomingDiffHighlights,
  countDocumentStats,
  dehydrateLiveBlocks,
  findTextRangesInDoc,
  extractDocumentTitle,
  extractOutline,
  extractWikiLinks,
  formatTimestamp,
  hydrateLiveBlocks,
  joinFrontmatter,
  normalizeVideoSrcInput,
  parseFrontmatterMeta,
  preprocessDisplayMathMarkdown,
  restoreNoteAssetUris,
  serializeDocToMarkdown,
  splitFrontmatter,
  updateFrontmatterPriority,
  updateFrontmatterStatus,
  updateFrontmatterTags,
} from './ui/markdownCodec.ts';

test('splitFrontmatter, title extraction, and status updates skip fenced live blocks', () => {
  const leadingLiveBlock =
    '```maka-spec\n{"root":"card"}\n```\n\n# Real Title\n\nLinks [[Design]] and [[Roadmap|Q4]].';
  assert.equal(extractDocumentTitle(leadingLiveBlock, 'Fallback'), 'Real Title');
  assert.deepEqual(extractWikiLinks(leadingLiveBlock), ['Design', 'Roadmap']);

  const withFm =
    '---\ntitle: Architecture\nstatus: in-progress\ntags: [stage, notes]\npriority: P0\n---\n# Heading\nBody';
  const meta = parseFrontmatterMeta(withFm);
  assert.deepEqual(meta, {
    title: 'Architecture',
    status: 'in-progress',
    tags: ['stage', 'notes'],
    priority: 'P0',
  });

  const updated = updateFrontmatterStatus(withFm, 'done');
  assert.equal(parseFrontmatterMeta(updated).status, 'done');
  assert.equal(splitFrontmatter(updated).body, '# Heading\nBody');
  assert.equal(joinFrontmatter(null, '# Plain'), '# Plain');
});
test('title and wiki-link extraction close a fence only on a matching fence', () => {
  for (const [open, inner] of [
    ['~~~md', '```'],
    ['````md', '```'],
    ['```md', '~~~'],
  ]) {
    const close = open.replace('md', '');
    const md = `${open}\n${inner}\n# Fake\n[[Ghost]]\n${close}\n# Real\n[[Target]]\n`;
    assert.equal(extractDocumentTitle(md, 'Fallback'), 'Real', md);
    assert.deepEqual(extractWikiLinks(md), ['Target'], md);
  }
  assert.equal(
    extractDocumentTitle('---\ntitle: Meta\n---\n~~~\n```\n# Fake\n~~~\n# Real\n'),
    'Meta',
  );
});

test('Notes readers keep headings, links and math after long inline code', () => {
  for (const prefix of ['```a``b```', '```` ``` ````', '    ```', '\t~~~']) {
    const md = [prefix, '# Real', '[[Target]]', '$$x$$'].join('\n');
    assert.equal(extractDocumentTitle(md), 'Real', prefix);
    assert.deepEqual(extractWikiLinks(md), ['Target'], prefix);
    assert.equal(
      preprocessDisplayMathMarkdown(md),
      md.replace('$$x$$', () => '```maka-math-dollar\nx\n```'),
    );
  }
});

test('only a matching marker with valid indentation can close a Notes code fence', () => {
  for (const [open, inner, close] of [
    ['  ~~~info`~', '    ~~~', '   ~~~~\t'],
    ['`````md', '````', '``````'],
    ['```', '```ts', '```'],
    ['```', '\t```', '```'],
    ['```', '```\u00a0', '```'],
  ]) {
    const code = [open, inner, '# Fake', '[[Ghost]]', '$$hidden$$', close].join('\n');
    const md = [code, '# Real', '[[Target]]', '$$visible$$'].join('\n');
    assert.equal(extractDocumentTitle(md), 'Real', code);
    assert.deepEqual(extractWikiLinks(md), ['Target'], code);
    assert.equal(
      preprocessDisplayMathMarkdown(md),
      [code, '# Real', '[[Target]]', '```maka-math-dollar', 'visible', '```'].join('\n'),
    );
  }
});

test('HTML export keeps a line-leading code span in its paragraph', () => {
  const html = buildNoteExportHtml({ title: 'Demo', markdown: 'before\n```a``b```\n# Real' });
  assert.ok(html.includes('<p>before <code>a``b</code></p>'), html);
  assert.ok(html.includes('<h1>Real</h1>'), html);
});

test('hydrateLiveBlocks and dehydrateLiveBlocks round-trip all 6 live blocks cleanly', () => {
  const doc = {
    type: 'doc',
    content: [
      { type: 'heading', attrs: { level: 1 }, content: [{ type: 'text', text: 'Demo Review' }] },
      {
        type: 'codeBlock',
        attrs: { language: 'rust' },
        content: [{ type: 'text', text: 'fn main() {}' }],
      },
      {
        type: 'codeBlock',
        attrs: { language: 'maka-video' },
        content: [
          {
            type: 'text',
            text: JSON.stringify({
              src: 'file:///tmp/demo.mp4',
              markers: [
                { time: 84, label: 'Drop' },
                { time: 12, label: 'Start' },
              ],
            }),
          },
        ],
      },
      {
        type: 'codeBlock',
        attrs: { language: 'maka-spec' },
        content: [{ type: 'text', text: '{"root":"card","elements":{}}' }],
      },
      {
        type: 'codeBlock',
        attrs: { language: 'maka-callout' },
        content: [{ type: 'text', text: JSON.stringify({ tone: 'warning', text: 'Watch IME' }) }],
      },
      {
        type: 'codeBlock',
        attrs: { language: 'maka-code-ref' },
        content: [
          {
            type: 'text',
            text: JSON.stringify({ path: 'src/lib.rs', startLine: 10, endLine: 24 }),
          },
        ],
      },
      {
        type: 'codeBlock',
        attrs: { language: 'maka-canvas' },
        content: [
          {
            type: 'text',
            text: JSON.stringify({
              strokes: [
                {
                  color: '#60A5FA',
                  points: [
                    [10, 10],
                    [80, 40],
                  ],
                },
              ],
            }),
          },
        ],
      },
      {
        type: 'codeBlock',
        attrs: { language: 'maka-web' },
        content: [
          { type: 'text', text: JSON.stringify({ url: 'https://example.com', title: 'Spec' }) },
        ],
      },
    ],
  };

  const hydrated = hydrateLiveBlocks(doc);
  assert.equal(hydrated.content[1].type, 'codeBlock');
  assert.equal(hydrated.content[2].type, 'makaVideo');
  assert.deepEqual(
    JSON.parse(hydrated.content[2].attrs.markersJson).map((m) => m.time),
    [12, 84],
  );
  assert.equal(hydrated.content[3].type, 'makaSpec');
  assert.equal(hydrated.content[4].type, 'makaCallout');
  assert.equal(hydrated.content[5].type, 'makaCodeRef');
  assert.equal(hydrated.content[6].type, 'makaCanvas');
  assert.equal(hydrated.content[7].type, 'makaWeb');

  const dehydrated = dehydrateLiveBlocks(hydrated);
  assert.deepEqual(
    dehydrated.content.slice(2).map((n) => n.attrs.language),
    ['maka-video', 'maka-spec', 'maka-callout', 'maka-code-ref', 'maka-canvas', 'maka-web'],
  );

  const outline = extractOutline(hydrated);
  assert.equal(outline.length, 1);
  assert.equal(outline[0].level, 1);
  assert.equal(outline[0].text, 'Demo Review');
  assert.equal(outline[0].index, 0);
  assert.equal(typeof outline[0].pos, 'number');
  assert.equal(outline[0].pos, 1);
  assert.equal(formatTimestamp(84), '01:24');
});

test('multi-line YAML tags list and empty frontmatter update cleanly', () => {
  const multiline =
    '---\ntitle: Multi\nstatus: todo\ntags:\n  - stage\n  - "agent-ax"\npriority: high\n---\n# Multi';
  const meta = parseFrontmatterMeta(multiline);
  assert.deepEqual(meta, {
    title: 'Multi',
    status: 'todo',
    tags: ['stage', 'agent-ax'],
    priority: 'high',
  });

  const emptyFm = '---\n---\n# Empty';
  const updatedEmpty = updateFrontmatterStatus(emptyFm, 'in-progress');
  assert.equal(parseFrontmatterMeta(updatedEmpty).status, 'in-progress');
  assert.equal(splitFrontmatter(updatedEmpty).body, '# Empty');
  assert.ok(!updatedEmpty.includes('---\n\nstatus:'), updatedEmpty);
});

test('a leading horizontal rule stays in the note body on readback', () => {
  const rule = { type: 'horizontalRule' };
  const paragraph = { type: 'paragraph', content: [{ type: 'text', text: 'Keep me' }] };
  const markdown = serializeDocToMarkdown({ type: 'doc', content: [rule, paragraph, rule] });
  assert.deepEqual(splitFrontmatter(markdown), { frontmatter: '', body: markdown });
  assert.equal(markdown, '***\n\nKeep me\n\n---\n');
});

test('serializeDocToMarkdown deterministically serializes blocks, tables, lists, marks, and live blocks without FFI', () => {
  const doc = {
    type: 'doc',
    content: [
      { type: 'heading', attrs: { level: 1 }, content: [{ type: 'text', text: 'Stage Plan' }] },
      {
        type: 'paragraph',
        content: [
          { type: 'text', text: 'Use ' },
          { type: 'text', text: 'Notes', marks: [{ type: 'bold' }] },
          { type: 'text', text: ' and ' },
          { type: 'text', text: 'code()', marks: [{ type: 'code' }] },
          { type: 'text', text: ' with ' },
          {
            type: 'text',
            text: 'docs',
            marks: [{ type: 'link', attrs: { href: 'https://example.com' } }],
          },
        ],
      },
      {
        type: 'paragraph',
        content: [
          { type: 'text', text: 'Caller intent (', marks: [{ type: 'bold' }] },
          { type: 'text', text: 'CallerIntent', marks: [{ type: 'bold' }, { type: 'code' }] },
          { type: 'text', text: ')', marks: [{ type: 'bold' }] },
          { type: 'text', text: ' in ' },
          {
            type: 'text',
            text: '@maka-agent/plugin-sdk',
            marks: [
              { type: 'code' },
              { type: 'link', attrs: { href: 'packages/plugin-sdk/README.md' } },
            ],
          },
        ],
      },
      {
        type: 'taskList',
        content: [
          {
            type: 'taskItem',
            attrs: { checked: true },
            content: [
              { type: 'paragraph', content: [{ type: 'text', text: 'Ship Host service' }] },
            ],
          },
          {
            type: 'taskItem',
            attrs: { checked: false },
            content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Polish diff view' }] }],
          },
        ],
      },
      {
        type: 'table',
        content: [
          {
            type: 'tableRow',
            content: [
              {
                type: 'tableHeader',
                content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Block' }] }],
              },
              {
                type: 'tableHeader',
                content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Fence' }] }],
              },
            ],
          },
          {
            type: 'tableRow',
            content: [
              {
                type: 'tableCell',
                content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Video' }] }],
              },
              {
                type: 'tableCell',
                content: [{ type: 'paragraph', content: [{ type: 'text', text: 'maka-video' }] }],
              },
            ],
          },
        ],
      },
      {
        type: 'makaCallout',
        attrs: { tone: 'warning', text: 'Do not dump base64 into markdown.' },
      },
      {
        type: 'makaCodeRef',
        attrs: { path: 'src/lib.rs', startLine: 1, endLine: 20, label: 'Core' },
      },
    ],
  };

  const md = serializeDocToMarkdown(doc);
  assert.ok(md.includes('# Stage Plan'), md);
  assert.ok(md.includes('Use **Notes** and `code()` with [docs](https://example.com)'), md);
  assert.ok(
    md.includes(
      '**Caller intent (`CallerIntent`)** in [`@maka-agent/plugin-sdk`](packages/plugin-sdk/README.md)',
    ),
    md,
  );
  assert.ok(md.includes('- [x] Ship Host service'), md);
  assert.ok(md.includes('- [ ] Polish diff view'), md);
  assert.ok(md.includes('| Block | Fence |'), md);
  assert.ok(md.includes('```maka-callout'), md);
  assert.ok(md.includes('"tone":"warning"'), md);
  assert.ok(md.includes('"label":"Core"'), md);
  assert.ok(md.includes('```maka-code-ref'), md);
});

test('computeIncomingDiffHighlights reports changed line counts and inline ranges', () => {
  const doc = {
    type: 'doc',
    content: [
      { type: 'heading', attrs: { level: 1 }, content: [{ type: 'text', text: 'Intro' }] },
      { type: 'paragraph', content: [{ type: 'text', text: 'Unchanged line' }] },
      { type: 'paragraph', content: [{ type: 'text', text: 'Local edited line' }] },
    ],
  };
  const local = '# Intro\n\nUnchanged line\n\nLocal edited line';
  const incoming = '# Intro\n\nUnchanged line\n\nAgent revised line\nExtra summary';
  const diff = computeIncomingDiffHighlights(doc, local, incoming);
  assert.ok(diff.addedLines >= 1, JSON.stringify(diff));
  assert.ok(diff.removedLines >= 1, JSON.stringify(diff));
  assert.ok(diff.highlights.length >= 1, JSON.stringify(diff));
  for (const h of diff.highlights) {
    assert.ok(h.from < h.to, JSON.stringify(h));
  }
});

test('serializeDocToMarkdown keeps link and image destinations whole', () => {
  const link = (href) =>
    serializeDocToMarkdown({
      type: 'doc',
      content: [
        {
          type: 'paragraph',
          content: [{ type: 'text', text: 'docs', marks: [{ type: 'link', attrs: { href } }] }],
        },
      ],
    });
  assert.equal(link('https://example.org/a)b'), '[docs](<https://example.org/a)b>)\n');
  assert.equal(link('My Notes/Design.md'), '[docs](<My Notes/Design.md>)\n');
  assert.equal(link('a<b>'), '[docs](<a\\<b\\>>)\n');
  assert.equal(link('C:\\My Docs\\'), '[docs](<C:\\\\My Docs\\\\>)\n');
  assert.equal(link('https://example.org/a_(b)'), '[docs](<https://example.org/a_(b)>)\n');
  assert.equal(link('https://example.org/a%29b'), '[docs](https://example.org/a%29b)\n');
  assert.equal(link('C:\\docs\\'), '[docs](<C:\\\\docs\\\\>)\n');
  assert.equal(link('guides\\#intro'), '[docs](<guides\\\\#intro>)\n');
  assert.equal(link('\\\\server\\share\\doc.md'), '[docs](<\\\\\\\\server\\\\share\\\\doc.md>)\n');
  assert.equal(link('a\rb\nc'), '[docs](a&#13;b&#10;c)\n');
  assert.equal(link('a\u001fb\u007f'), '[docs](<a\u001fb\u007f>)\n');
  assert.equal(link('/?a=1&b=2'), '[docs](/?a=1&b=2)\n');
  assert.equal(link('a&#10;b&copy;'), '[docs](<a\\&#10;b\\&copy;>)\n');
  const image = (src) => ({ type: 'image', attrs: { src, alt: 'pic' } });
  assert.equal(
    serializeDocToMarkdown({
      type: 'doc',
      content: [{ type: 'paragraph', content: [image('i)1.png')] }, image('a b.png')],
    }),
    '![pic](<i)1.png>)\n\n![pic](<a b.png>)\n',
  );
  assert.equal(
    serializeDocToMarkdown({ type: 'doc', content: [image('a b\r\nc.png')] }),
    '![pic](<a b&#13;&#10;c.png>)\n',
  );
  const html = buildNoteExportHtml({
    title: 'Links',
    markdown: `${link('https://example.org/a)b')}${link('My Notes/Design.md')}${link('a<b>')}`,
  });
  assert.ok(html.includes('<a href="https://example.org/a)b">docs</a>'), html);
  assert.ok(html.includes('<a href="My Notes/Design.md">docs</a>'), html);
  assert.ok(html.includes('<a href="a&lt;b&gt;">docs</a>'), html);
});

test('HTML export embeds Notes images with bracketed filenames', () => {
  const src = 'note-asset://' + 'a'.repeat(64) + '.png';
  const data = 'data:image/png;base64,AAAA';
  const assetDataUris = new Map([[src, data]]);
  for (const alt of ['plot1.png', 'plot[1.png', 'plot[1].png', 'plot[1][2](copy).png']) {
    const image = { type: 'image', attrs: { src, alt } };
    for (const node of [image, { type: 'paragraph', content: [image] }]) {
      const markdown = serializeDocToMarkdown({ type: 'doc', content: [node] });
      assert.deepEqual(extractExportImageAssetUris(markdown), [src], alt);
      const html = buildNoteExportHtml({ markdown, assetDataUris });
      assert.ok(html.includes(`<img src="${data}" alt="${alt}" />`), alt);
    }
  }
});

test('HTML export keeps wrapped destinations separate from nearby links and code', () => {
  const asset = 'note-asset://' + 'a'.repeat(64) + '.png';
  const markdown = [
    '![pic](<https://example.org/a)b.png>)',
    '[one](<https://example.org/1)2>) [two](<My Notes/Design.md>)',
    '[path](<guides\\\\#intro>) [literal](<a\\&#10;b\\&copy;>)',
    '[line](a&#10;b) [blocked](<javascript:alert(1)>)',
    '``[code](<a)b>) `literal``',
    `![asset](<${asset}>)`,
  ].join(' ');
  const html = buildNoteExportHtml({ title: 'Links', markdown });
  assert.ok(html.includes('<img src="https://example.org/a)b.png" alt="pic" />'), html);
  assert.ok(
    html.includes('<a href="https://example.org/1)2">one</a> <a href="My Notes/Design.md">two</a>'),
    html,
  );
  assert.ok(html.includes('<a href="guides\\#intro">path</a>'), html);
  assert.ok(html.includes('<a href="a&amp;#10;b&amp;copy;">literal</a>'), html);
  assert.ok(!html.includes('>line</a>') && !html.includes('javascript:'), html);
  assert.ok(html.includes('<code>[code](&lt;a)b&gt;) `literal</code>'), html);
  assert.deepEqual(extractExportImageAssetUris(markdown), [asset]);
});

test('serializeDocToMarkdown escapes literal Markdown syntax while preserving [[WikiLinks]]', () => {
  const doc = {
    type: 'doc',
    content: [
      {
        type: 'paragraph',
        content: [
          { type: 'text', text: '*literal* _under_ `raw` [not a link] and [[Architecture]]' },
        ],
      },
      {
        type: 'paragraph',
        content: [{ type: 'text', text: '# not heading' }],
      },
      {
        type: 'paragraph',
        content: [{ type: 'text', text: '1. not ordered list' }],
      },
    ],
  };
  const md = serializeDocToMarkdown(doc);
  assert.ok(
    md.includes('\\*literal\\* \\_under\\_ \\`raw\\` \\[not a link\\] and [[Architecture]]'),
    md,
  );
  assert.ok(md.includes('\\# not heading'), md);
  assert.ok(md.includes('1\\. not ordered list'), md);
});

test('updateFrontmatterPriority and updateFrontmatterTags round-trip cleanly', () => {
  const base = '# Untitled\n\nBody';
  const withPriority = updateFrontmatterPriority(base, 'high');
  assert.equal(parseFrontmatterMeta(withPriority).priority, 'high');
  const withTags = updateFrontmatterTags(withPriority, ['notes', 'stage', 'notes']);
  assert.deepEqual(parseFrontmatterMeta(withTags).tags, ['notes', 'stage']);
  const cleared = updateFrontmatterPriority(withTags, null);
  assert.equal(parseFrontmatterMeta(cleared).priority, undefined);
  assert.deepEqual(parseFrontmatterMeta(cleared).tags, ['notes', 'stage']);

  // Empty YAML keys must NEVER consume the following key or closing --- delimiter.
  const emptyPriority = '---\npriority:\ntitle: Doc\n---\n# Doc';
  const updatedEmptyPriority = updateFrontmatterPriority(emptyPriority, 'medium');
  assert.equal(parseFrontmatterMeta(updatedEmptyPriority).title, 'Doc');
  assert.equal(parseFrontmatterMeta(updatedEmptyPriority).priority, 'medium');

  const emptyTagsAtEnd = '---\ntitle: Keep\ntags:\n---\n# Keep';
  const updatedEmptyTags = updateFrontmatterTags(emptyTagsAtEnd, ['alpha']);
  assert.equal(parseFrontmatterMeta(updatedEmptyTags).title, 'Keep');
  assert.deepEqual(parseFrontmatterMeta(updatedEmptyTags).tags, ['alpha']);
  assert.equal(splitFrontmatter(updatedEmptyTags).body, '# Keep');
});

test('serializeDocToMarkdown keeps block images in table headers and cells', () => {
  const chart = { type: 'image', attrs: { src: 'plot 1.png', alt: 'chart' } };
  const label = { type: 'paragraph', content: [{ type: 'text', text: 'Sales' }] };
  const row = (type, content) => ({ type: 'tableRow', content: [{ type, content }] });
  const table = {
    type: 'table',
    content: [row('tableHeader', [chart]), row('tableCell', [label, chart])],
  };
  assert.equal(
    serializeDocToMarkdown({ type: 'doc', content: [table] }),
    '| ![chart](<plot 1.png>) |\n| --- |\n| Sales ![chart](<plot 1.png>) |\n',
  );
});

test('serializeDocToMarkdown escapes pipes in table cells exactly once', () => {
  const doc = {
    type: 'doc',
    content: [
      {
        type: 'table',
        content: [
          {
            type: 'tableRow',
            content: [
              {
                type: 'tableHeader',
                content: [{ type: 'paragraph', content: [{ type: 'text', text: 'A|B' }] }],
              },
              {
                type: 'tableHeader',
                content: [
                  {
                    type: 'paragraph',
                    content: [{ type: 'text', text: 'x|y', marks: [{ type: 'code' }] }],
                  },
                ],
              },
            ],
          },
        ],
      },
    ],
  };
  const md = serializeDocToMarkdown(doc);
  assert.ok(md.includes('| A\\|B | `x\\|y` |'), md);
  assert.ok(!md.includes('\\\\|'), md);
});
test('serializeDocToMarkdown fences code longer than any backtick run inside it', () => {
  const block = (text, language = 'md') => ({
    type: 'doc',
    content: [{ type: 'codeBlock', attrs: { language }, content: [{ type: 'text', text }] }],
  });
  assert.equal(serializeDocToMarkdown(block('````\n# inside')), '`````md\n````\n# inside\n`````\n');
  assert.equal(serializeDocToMarkdown(block('x\n```\ny')), '````md\nx\n```\ny\n````\n');
  assert.equal(serializeDocToMarkdown(block('plain')), '```md\nplain\n```\n');
  assert.equal(serializeDocToMarkdown(block('~~~~', 'foo`bar')), '~~~~~foo`bar\n~~~~\n~~~~~\n');
  assert.equal(serializeDocToMarkdown(block('x', '~foo`bar')), '~~~ ~foo`bar\nx\n~~~\n');
  assert.equal(serializeDocToMarkdown(block('x', 'ts\r\n# extra')), '```ts\nx\n```\n');
  const span = (text) => ({
    type: 'doc',
    content: [{ type: 'paragraph', content: [{ type: 'text', text, marks: [{ type: 'code' }] }] }],
  });
  assert.equal(serializeDocToMarkdown(span('a``b')), '```a``b```\n');
  assert.equal(serializeDocToMarkdown(span('```')), '```` ``` ````\n');
  assert.equal(serializeDocToMarkdown(span('`x')), '`` `x ``\n');
  assert.equal(serializeDocToMarkdown(span(' a ')), '`  a  `\n');
  assert.equal(serializeDocToMarkdown(span('a`b')), '``a`b``\n');
  assert.equal(serializeDocToMarkdown(span(' ')), '` `\n');
  assert.equal(serializeDocToMarkdown(span('  ')), '`  `\n');
  assert.equal(serializeDocToMarkdown(span(' \t ')), '`  \t  `\n');
  assert.equal(serializeDocToMarkdown(span('x`')), '`` x` ``\n');
  assert.equal(serializeDocToMarkdown(span(' `')), '``  ` ``\n');
  assert.equal(serializeDocToMarkdown(span('` ')), '`` `  ``\n');
  assert.equal(serializeDocToMarkdown(span('ab')), '`ab`\n');
});

test('preprocessDisplayMathMarkdown and hydrateLiveBlocks preserve inline code and list schema', () => {
  const raw = [
    '`$$inline_code$$`',
    '',
    '- First:',
    '',
    '  $$indented_in_list$$',
    '',
    '  Still in list.',
    '',
    '$$',
    '\\begin{pmatrix} a & b \\\\ c & d \\end{pmatrix}',
    '$$',
    '',
    '```math',
    '\\sum_{i=1}^n i^2',
    '```',
  ].join('\n');
  const pre = preprocessDisplayMathMarkdown(raw);
  assert.ok(pre.includes('`$$inline_code$$`'), pre);
  assert.ok(pre.includes('  $$indented_in_list$$'), pre);

  // Code examples inside blockquoted fences or 4-space indented code blocks stay untouched
  const codeWithMath = [
    '> ```python',
    '> expr = r"$\\alpha_i$"',
    '> ```',
    '',
    '    expr = r"$\\alpha_i$"',
  ].join('\n');
  assert.equal(preprocessDisplayMathMarkdown(codeWithMath), codeWithMath);
  assert.ok(!pre.includes('```maka-math-dollar\nindented_in_list'), pre);
  assert.ok(
    pre.includes('```maka-math-dollar\n\\begin{pmatrix} a & b \\\\ c & d \\end{pmatrix}\n```'),
    pre,
  );

  const doc = {
    type: 'doc',
    content: [
      {
        type: 'codeBlock',
        attrs: { language: 'mermaid' },
        content: [{ type: 'text', text: 'flowchart LR\n  A --> B' }],
      },
      {
        type: 'paragraph',
        content: [{ type: 'text', text: '$$x$$', marks: [{ type: 'code' }] }],
      },
      {
        type: 'listItem',
        content: [{ type: 'paragraph', content: [{ type: 'text', text: '$$x$$' }] }],
      },
      {
        type: 'codeBlock',
        attrs: { language: 'maka-math-dollar' },
        content: [{ type: 'text', text: '\\frac{a+b}{c}' }],
      },
      {
        type: 'codeBlock',
        attrs: { language: 'latex' },
        content: [{ type: 'text', text: '\\sum_{i=1}^n i^2' }],
      },
    ],
  };
  const hydrated = hydrateLiveBlocks(doc);
  assert.deepEqual(
    hydrated.content.map((n) => n.type),
    ['makaMermaid', 'paragraph', 'listItem', 'makaMath', 'makaMath'],
  );
  assert.equal(hydrated.content[2].content[0].type, 'paragraph');
  assert.equal(hydrated.content[3].attrs.delimiter, 'dollar');
  assert.equal(hydrated.content[4].attrs.delimiter, 'fence');

  const md = serializeDocToMarkdown(hydrated);
  assert.ok(md.includes('$$\n\\frac{a+b}{c}\n$$'), md);
  assert.ok(md.includes('```math\n\\sum_{i=1}^n i^2\n```'), md);
});

test('buildNoteExportHtml handles unclosed $$, single-escaped query URLs, and safe href protocols', () => {
  const md = [
    '# Technical Spec',
    '',
    '$$ unclosed formula line',
    '',
    'Visit [docs](https://example.org/?a=1&b=2) and [bad](javascript:alert(1)).',
    '',
    'Energy is $E = mc^2$ and see [[Design]].',
    '',
    '$$',
    '\\int_0^\\infty e^{-x^2} dx = \\frac{\\sqrt{\\pi}}{2}',
    '$$',
    '',
    '```mermaid',
    'flowchart LR',
    '  A --> B',
    '```',
    '',
    '```maka-web',
    '{"url":"javascript:alert(2)","title":"Blocked"}',
    '```',
    '',
    '![diagram](note-asset://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.png)',
    '',
    '| Col A | Col B |',
    '| --- | --- |',
    '| 1 | 2 |',
  ].join('\n');

  const html = buildNoteExportHtml({
    markdown: md,
    assetDataUris: new Map([
      [
        'note-asset://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.png',
        'data:image/png;base64,AAAA',
      ],
    ]),
    renderMermaidSvg: () => '<svg class="mock-mermaid"></svg>',
    renderMathSvg: (tex) => `<svg data-tex="${tex.length}"></svg>`,
  });
  assert.ok(html.includes('href="https://example.org/?a=1&amp;b=2"'), html);
  assert.ok(!html.includes('&amp;amp;'), html);
  assert.ok(!html.includes('javascript:'), html);
  assert.ok(html.includes('$$ unclosed formula line'), html);

  // Code fence (including inside blockquote) must not be collected, while callout image IS collected
  const withCodeAsset = [
    '```md',
    '![example](note-asset://bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.png)',
    '```',
    '> ````md',
    '> ```',
    '>     ````',
    '> ![quoted-code](note-asset://cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc.png)',
    '> ```',
    '> ````',
    '```maka-callout',
    '{"tone":"info","text":"See ![callout](note-asset://dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd.png)"}',
    '```',
    '![real](note-asset://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.png)',
  ].join('\n');
  assert.deepEqual(extractExportImageAssetUris(withCodeAsset).sort(), [
    'note-asset://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.png',
    'note-asset://dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd.png',
  ]);

  // Inline TeX escapes ($\{x\}$ and $\alpha_i$) round-trip through CommonMark escaping and export cleanly
  const inlineMathDoc = {
    type: 'doc',
    content: [
      {
        type: 'paragraph',
        content: [
          { type: 'text', text: 'Set $\\{x\\}$, $\\alpha_i$, $a|b$, $x<y$, and $\\|v\\|$ with ' },
          { type: 'text', text: 'italics', marks: [{ type: 'italic' }] },
        ],
      },
    ],
  };
  const serializedInline = serializeDocToMarkdown(inlineMathDoc);
  // Standard CommonMark unescape restores exact editor text on reopen
  const cmarkUnescaped = serializedInline.replace(/\\([\\*_`\[\]~<>|])/g, '$1');
  assert.ok(
    cmarkUnescaped.includes('Set $\\{x\\}$, $\\alpha_i$, $a|b$, $x<y$, and $\\|v\\|$'),
    cmarkUnescaped,
  );
  const seenTex = [];
  const inlineHtml = buildNoteExportHtml({
    markdown: serializedInline,
    renderMathSvg: (tex) => {
      seenTex.push(tex);
      return '<svg class="inline-ok"></svg>';
    },
  });
  assert.deepEqual(seenTex, ['\\{x\\}', '\\alpha_i', 'a|b', 'x<y', '\\|v\\|']);

  // Multiline math fence inside a list item keeps body lines indented to preserve list structure
  const listMathDoc = {
    type: 'doc',
    content: [
      {
        type: 'bulletList',
        content: [
          {
            type: 'listItem',
            content: [
              { type: 'paragraph', content: [{ type: 'text', text: 'Derivation:' }] },
              {
                type: 'makaMath',
                attrs: { source: 'x + y\na + b', delimiter: 'fence' },
              },
            ],
          },
        ],
      },
    ],
  };
  const listMathMd = serializeDocToMarkdown(listMathDoc);
  assert.equal(listMathMd, '- Derivation:\n  ```math\n  x + y\n  a + b\n  ```\n');
  const listMathBlocks = [];
  const listMathHtml = buildNoteExportHtml({
    markdown: listMathMd,
    renderMathSvg: (tex, display) => {
      if (display) listMathBlocks.push(tex.trim());
      return '<svg class="list-math-ok"></svg>';
    },
  });
  assert.ok(
    listMathHtml.includes(
      '<ul><li>Derivation:<div class="math-block"><svg class="list-math-ok"></svg></div></li></ul>',
    ),
    listMathHtml,
  );
  assert.deepEqual(listMathBlocks, ['x + y\na + b']);

  // 4-space-indented closing fence inside a 4-backtick fence must NOT terminate the fence in preprocessDisplayMathMarkdown
  const indentedFenceCode = ['````md', '    ````', '$$x$$', '````'].join('\n');
  assert.equal(preprocessDisplayMathMarkdown(indentedFenceCode), indentedFenceCode);

  // Two-digit ordered list item uses exact marker-width indent (4 spaces for "10. ") and exports as one <ol start="10">
  const olMathDoc = {
    type: 'doc',
    content: [
      {
        type: 'orderedList',
        attrs: { start: 10 },
        content: [
          {
            type: 'listItem',
            content: [
              { type: 'paragraph', content: [{ type: 'text', text: 'First' }] },
              { type: 'makaMath', attrs: { source: 'x + y\na + b', delimiter: 'fence' } },
            ],
          },
          {
            type: 'listItem',
            content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Next' }] }],
          },
        ],
      },
    ],
  };
  const olMathMd = serializeDocToMarkdown(olMathDoc);
  assert.equal(olMathMd, '10. First\n    ```math\n    x + y\n    a + b\n    ```\n11. Next\n');
  const olSeen = [];
  const olHtml = buildNoteExportHtml({
    markdown: olMathMd,
    renderMathSvg: (tex, display) => {
      if (display) olSeen.push(tex);
      return '<svg class="ol-math"></svg>';
    },
  });
  assert.deepEqual(olSeen, ['x + y\na + b']);
  assert.ok(
    olHtml.includes(
      '<ol start="10"><li>First<div class="math-block"><svg class="ol-math"></svg></div></li><li>Next</li></ol>',
    ),
    olHtml,
  );

  // Inline matrix ampersands (&) and row breaks (\\) survive serialize -> export symmetrically
  const matrixDoc = {
    type: 'doc',
    content: [
      {
        type: 'paragraph',
        content: [{ type: 'text', text: '$\\begin{pmatrix}a&b\\\\c&d\\end{pmatrix}$' }],
      },
    ],
  };
  const matrixSeen = [];
  buildNoteExportHtml({
    markdown: serializeDocToMarkdown(matrixDoc),
    renderMathSvg: (tex) => {
      matrixSeen.push(tex);
      return '<svg />';
    },
  });
  assert.deepEqual(matrixSeen, ['\\begin{pmatrix}a&b\\\\c&d\\end{pmatrix}']);

  // Default dollar-delimited makaMath inside a list item serializes as a standard math fence so reopen preserves it
  const listDollarMathDoc = {
    type: 'doc',
    content: [
      {
        type: 'bulletList',
        content: [
          {
            type: 'listItem',
            content: [
              { type: 'paragraph', content: [{ type: 'text', text: 'First' }] },
              { type: 'makaMath', attrs: { source: 'E = mc^2', delimiter: 'dollar' } },
            ],
          },
        ],
      },
    ],
  };
  assert.equal(
    serializeDocToMarkdown(listDollarMathDoc),
    '- First\n  ```math\n  E = mc^2\n  ```\n',
  );

  // Blockquote containing a math fence renders the SVG inside <blockquote>
  const quoteMathDoc = {
    type: 'doc',
    content: [
      {
        type: 'blockquote',
        content: [{ type: 'makaMath', attrs: { source: 'E = mc^2', delimiter: 'dollar' } }],
      },
    ],
  };
  const quoteMathMd = serializeDocToMarkdown(quoteMathDoc);
  const quoteMathSeen = [];
  const quoteMathHtml = buildNoteExportHtml({
    markdown: quoteMathMd,
    renderMathSvg: (tex, display) => {
      if (display) quoteMathSeen.push(tex);
      return '<svg class="quote-math"></svg>';
    },
  });
  assert.deepEqual(quoteMathSeen, ['E = mc^2']);
  assert.ok(
    quoteMathHtml.includes(
      '<blockquote><div class="math-block"><svg class="quote-math"></svg></div></blockquote>',
    ),
    quoteMathHtml,
  );

  // Deeply nested lists (14 levels) preserve text past the recursion cap without parsing code examples as assets
  const deepListLines = Array.from(
    { length: 14 },
    (_, idx) => `${'  '.repeat(idx)}- Level ${idx + 1}`,
  );
  const deepIndent = '  '.repeat(14);
  deepListLines.push(
    `${deepIndent}${'```md'}`,
    `${deepIndent}![deep-example](note-asset://eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee.png)`,
    `${deepIndent}${'```'}`,
  );
  const deepListMd = deepListLines.join('\n');
  const deepHtml = buildNoteExportHtml({ markdown: deepListMd });
  assert.ok(deepHtml.includes('Level 14'), deepHtml);
  assert.deepEqual(extractExportImageAssetUris(deepListMd), []);
  assert.ok(inlineHtml.includes('<em>italics</em>'), inlineHtml);

  assert.ok(html.includes('<h1>Technical Spec</h1>'));
  assert.ok(html.includes('class="inline-math"'));
  assert.ok(html.includes('class="math-block"'));
  assert.ok(html.includes('class="mock-mermaid"'));
  assert.ok(html.includes('src="data:image/png;base64,AAAA"'));
  assert.ok(html.includes('<table><thead><tr><th>Col A</th><th>Col B</th></tr></thead>'));
});

test('buildNoteExportHtml keeps inline code spans containing backticks whole', () => {
  const body = (markdown) => {
    const html = buildNoteExportHtml({ markdown, title: 'T' });
    return html.slice(html.indexOf('<body'), html.lastIndexOf('</body>'));
  };
  const chain = (text) =>
    body(
      serializeDocToMarkdown({
        type: 'doc',
        content: [
          { type: 'paragraph', content: [{ type: 'text', text, marks: [{ type: 'code' }] }] },
        ],
      }),
    );
  assert.match(chain('a`b'), /<p><code>a`b<\/code><\/p>/);
  for (const [markdown, expected] of [
    ['``a`b``', '<code>a`b</code>'],
    ['``a``b``', '<code>a</code>b``'],
    ['``a```b``', '<code>a```b</code>'],
    ['`` `x ``', '<code>`x</code>'],
    ['`npm run build`', '<code>npm run build</code>'],
    ['`  `', '<code>  </code>'],
    ['` \t `', '<code>\t</code>'],
    ['` \u00a0 `', '<code>\u00a0</code>'],
    ['``', '``'],
    ['``a`', '``a`'],
    ['Use ```x``', 'Use ```x``'],
    ['Use `` for fence and `npm` here', 'Use `` for fence and <code>npm</code> here'],
    [
      '``oops [link](https://a.com) `ok`',
      '``oops <a href="https://a.com">link</a> <code>ok</code>',
    ],
  ]) {
    const actual = body(markdown);
    assert.ok(actual.includes('<p>' + expected + '</p>'), actual);
  }
  const uri = 'note-asset://' + 'a'.repeat(64) + '.png';
  assert.deepEqual(extractExportImageAssetUris('``oops ![asset](' + uri + ') `ok`'), [uri]);
});
test('buildNoteExportHtml renders hard line breaks and joins soft ones', () => {
  const body = (markdown) => {
    const html = buildNoteExportHtml({ markdown, title: 'T' });
    return html.slice(html.indexOf('<body'), html.lastIndexOf('</body>'));
  };
  assert.ok(body('A  \nB\n').includes('<p>A<br />B</p>'), body('A  \nB\n'));
  assert.ok(body('A\\\nB\n').includes('<p>A<br />B</p>'), body('A\\\nB\n'));
  assert.ok(body('> **A  \n> B**\n').includes('<p><strong>A<br />B</strong></p>'));
  assert.ok(body('A\\\\\nB\n').includes('<p>A\\\\ B</p>'), body('A\\\\\nB\n'));
  assert.ok(body('A\nB\n').includes('<p>A B</p>'));
  assert.ok(body('A\uE00BB').includes('<p>A\uE00BB</p>'));
  assert.ok(body('`A  \nB`').includes('<code>A   B</code>'));
  assert.ok(body('```\nA  \nB\n```\n').includes('<code>A  \nB</code>'));
});
test('buildNoteExportHtml preserves uploaded SVG note assets and external HTTPS images in standalone HTML', () => {
  const svgUri =
    'note-asset://ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff.svg';
  const svgDataUri =
    'data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciPjwvc3ZnPg==';
  const md = [
    '# Visual Notes',
    '',
    `![vector](${svgUri})`,
    '',
    '![remote](https://example.org/diagram.png)',
    '',
    '![bad-js](javascript:alert(1))',
    '![bad-file](file:///etc/passwd)',
    '![bad-data-html](data:text/html;base64,PHNjcmlwdD4=)',
  ].join('\n');

  assert.deepEqual(extractExportImageAssetUris(md), [svgUri]);

  const html = buildNoteExportHtml({
    markdown: md,
    assetDataUris: new Map([[svgUri, svgDataUri]]),
  });
  assert.ok(html.includes(`src="${svgDataUri}"`), html);
  assert.ok(html.includes('src="https://example.org/diagram.png"'), html);
  assert.ok(!html.includes('img-src data:;'), html);
  assert.ok(!html.includes('javascript:alert'), html);
  assert.ok(!html.includes('file:///etc/passwd'), html);
  assert.ok(!html.includes('data:text/html'), html);
});

test('findTextRangesInDoc locates exact ProseMirror offsets and countDocumentStats counts CJK + Latin words', () => {
  const doc = {
    type: 'doc',
    content: [
      {
        type: 'heading',
        attrs: { level: 1 },
        content: [{ type: 'text', text: 'Maka Notes 笔记' }],
      },
      {
        type: 'paragraph',
        content: [{ type: 'text', text: 'Write maka notes faster.' }],
      },
    ],
  };
  const matches = findTextRangesInDoc(doc, 'maka');
  assert.equal(matches.length, 2);
  assert.deepEqual(matches[0], { from: 1, to: 5 });
  assert.deepEqual(matches[1], { from: 22, to: 26 });

  const stats = countDocumentStats(doc);
  assert.equal(stats.words, 8);
  assert.ok(stats.chars > 25);

  // Cross-mark span (note + bold book) and Unicode case-folding expansion (İstanbul)
  const richDoc = {
    type: 'doc',
    content: [
      {
        type: 'paragraph',
        content: [
          { type: 'text', text: 'note' },
          { type: 'text', text: 'book', marks: [{ type: 'bold' }] },
        ],
      },
      {
        type: 'paragraph',
        content: [{ type: 'text', text: 'İstanbul' }],
      },
    ],
  };
  assert.deepEqual(findTextRangesInDoc(richDoc, 'notebook'), [{ from: 1, to: 9 }]);
  // Paragraph 2 starts at offset 1 + 8 + 1 = 10 -> text starts at 11: İ(11) s(12) t(13) a(14) n(15)
  assert.deepEqual(findTextRangesInDoc(richDoc, 'stan'), [{ from: 12, to: 16 }]);

  // Context-dependent Unicode folding (Greek final sigma) matches across cases
  const greekDoc = {
    type: 'doc',
    content: [{ type: 'paragraph', content: [{ type: 'text', text: 'ΚΌΣΜΟΣ' }] }],
  };
  assert.deepEqual(findTextRangesInDoc(greekDoc, 'κόσμος'), [{ from: 1, to: 7 }]);
  assert.deepEqual(findTextRangesInDoc(greekDoc, 'ΚΌΣΜΟΣ'), [{ from: 1, to: 7 }]);
});

test('note Find keeps UTF-16 offsets across marks, expansions and inline boundaries', () => {
  const doc = {
    type: 'doc',
    content: [
      {
        type: 'paragraph',
        content: [
          { type: 'text', text: '📚Ab' },
          { type: 'text', text: 'aB', marks: [{ type: 'bold' }] },
          { type: 'hardBreak' },
          { type: 'text', text: 'İabİAB' },
        ],
      },
    ],
  };
  assert.deepEqual(findTextRangesInDoc(doc, 'ab'), [
    { from: 3, to: 5 },
    { from: 5, to: 7 },
    { from: 9, to: 11 },
    { from: 12, to: 14 },
  ]);
  assert.deepEqual(findTextRangesInDoc(doc, 'ba'), [{ from: 4, to: 6 }]);
  assert.deepEqual(findTextRangesInDoc(doc, 'i'), [
    { from: 8, to: 9 },
    { from: 11, to: 12 },
  ]);
  assert.deepEqual(findTextRangesInDoc(doc, 'bİa'), [{ from: 10, to: 13 }]);
  assert.deepEqual(findTextRangesInDoc(doc, 'abİabİab'), []);
  assert.deepEqual(findTextRangesInDoc(doc, '\ud83d'), [{ from: 1, to: 3 }]);
});

test('H1-H6 headings round-trip and appear in outline with exact levels', () => {
  const doc = {
    type: 'doc',
    content: [1, 2, 3, 4, 5, 6].map((level) => ({
      type: 'heading',
      attrs: { level },
      content: [{ type: 'text', text: `Level ${level}` }],
    })),
  };
  const outline = extractOutline(doc);
  assert.deepEqual(
    outline.map((h) => [h.level, h.text]),
    [
      [1, 'Level 1'],
      [2, 'Level 2'],
      [3, 'Level 3'],
      [4, 'Level 4'],
      [5, 'Level 5'],
      [6, 'Level 6'],
    ],
  );
  const md = serializeDocToMarkdown(doc);
  assert.equal(
    md,
    '# Level 1\n\n## Level 2\n\n### Level 3\n\n#### Level 4\n\n##### Level 5\n\n###### Level 6\n',
  );
});

test('normalizeVideoSrcInput converts Windows, verbatim, UNC, Explorer-quoted, and POSIX local paths into file URLs', () => {
  assert.equal(
    normalizeVideoSrcInput('C:\\Users\\alice\\Videos\\demo.mp4'),
    'file:///C:/Users/alice/Videos/demo.mp4',
  );
  assert.equal(
    normalizeVideoSrcInput('"C:\\Users\\alice\\My Videos\\clip [1]#?.mp4"'),
    'file:///C:/Users/alice/My%20Videos/clip%20%5B1%5D%23%3F.mp4',
  );
  assert.equal(
    normalizeVideoSrcInput('\\\\?\\C:\\Users\\alice\\demo.mp4'),
    'file:///C:/Users/alice/demo.mp4',
  );
  assert.equal(
    normalizeVideoSrcInput('\\\\?\\UNC\\server\\share\\My Videos\\demo.mp4'),
    'file://server/share/My%20Videos/demo.mp4',
  );
  assert.equal(
    normalizeVideoSrcInput('C:/Users/alice/demo.mp4'),
    'file:///C:/Users/alice/demo.mp4',
  );
  assert.equal(
    normalizeVideoSrcInput('\\\\server\\share\\My Videos\\demo.mp4'),
    'file://server/share/My%20Videos/demo.mp4',
  );
  assert.equal(
    normalizeVideoSrcInput('/Users/alice/My Videos/demo [1].mp4'),
    'file:///Users/alice/My%20Videos/demo%20%5B1%5D.mp4',
  );
  assert.equal(normalizeVideoSrcInput('//cdn.example.com/demo.mp4'), '//cdn.example.com/demo.mp4');
  assert.equal(
    normalizeVideoSrcInput('file:///C:/Users/alice/demo.mp4'),
    'file:///C:/Users/alice/demo.mp4',
  );
  assert.equal(
    normalizeVideoSrcInput('https://example.com/demo.mp4?t=10'),
    'https://example.com/demo.mp4?t=10',
  );
  assert.equal(normalizeVideoSrcInput('note-asset://abc123.mp4'), 'note-asset://abc123.mp4');
  assert.equal(normalizeVideoSrcInput('   '), '');
});

test('saving notes restores repeated image URLs, keeps unknown data and preserves literal playback URLs', () => {
  const a = `note-asset://${'a'.repeat(64)}.png`;
  const b = `note-asset://${'b'.repeat(64)}.png`;
  const video = `note-asset://${'c'.repeat(64)}.mp4`;
  const first = 'data:image/png;base64,AAAA';
  const second = first + 'BBBB';
  const other = first + 'CCCC';
  const blob = 'blob:note/$&';
  const assets = new Map([
    [first, a],
    [second, b],
    [blob, video],
  ]);
  assert.equal(restoreNoteAssetUris(other, new Map([[first, a]])), other);
  const note = (urls) => urls.map((url) => `![](${url})`).join('\n');
  assert.equal(
    restoreNoteAssetUris(note([second, first, blob, other, second]), assets),
    note([b, a, video, other, b]),
  );
});
