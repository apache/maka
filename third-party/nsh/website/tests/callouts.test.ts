import { expect, test } from 'bun:test';
import { remarkCallouts } from '../src/lib/remark-callouts.js';

type MdNode = {
  type: string;
  value?: string;
  children?: MdNode[];
  data?: {
    hName?: string;
    hProperties?: { className?: string[] };
  };
};

function run(children: MdNode[], path = '/docs/guide.md') {
  const tree: MdNode = { type: 'root', children };
  remarkCallouts()(tree, { path });
  return tree;
}

function quote(...children: MdNode[]): MdNode {
  return { type: 'blockquote', children };
}

function paragraph(...children: MdNode[]): MdNode {
  return { type: 'paragraph', children };
}

function text(value: string): MdNode {
  return { type: 'text', value };
}

function titleParagraph(value: string): MdNode {
  return {
    type: 'paragraph',
    data: { hProperties: { className: ['callout__title'] } },
    children: [text(value)],
  };
}

test('a note blockquote becomes an aside with a title and the body without the marker', () => {
  const bq = quote(paragraph(text('[!NOTE]\nKeep this in mind.')));
  run([bq]);

  expect(bq.data).toEqual({
    hName: 'aside',
    hProperties: { className: ['callout', 'callout--note'] },
  });
  expect(bq.children).toEqual([
    titleParagraph('Note'),
    paragraph(text('Keep this in mind.')),
  ]);
});

test('all five alert kinds get their own class and English title', () => {
  const kinds = [
    ['NOTE', 'note', 'Note'],
    ['TIP', 'tip', 'Tip'],
    ['IMPORTANT', 'important', 'Important'],
    ['WARNING', 'warning', 'Warning'],
    ['CAUTION', 'caution', 'Caution'],
  ] as const;

  for (const [marker, kind, title] of kinds) {
    const bq = quote(paragraph(text(`[!${marker}]\nBody.`)));
    run([bq]);

    expect(bq.data).toEqual({
      hName: 'aside',
      hProperties: { className: ['callout', `callout--${kind}`] },
    });
    expect(bq.children).toEqual([
      titleParagraph(title),
      paragraph(text('Body.')),
    ]);
  }
});

test('a lower-case marker produces the same callout class and title', () => {
  const bq = quote(paragraph(text('[!tip]\nTry this.')));
  run([bq]);

  expect(bq.data).toEqual({
    hName: 'aside',
    hProperties: { className: ['callout', 'callout--tip'] },
  });
  expect(bq.children).toEqual([
    titleParagraph('Tip'),
    paragraph(text('Try this.')),
  ]);
});

test('a page under /zh-CN/ gets Chinese titles', () => {
  const kinds = [
    ['NOTE', 'note', '备注'],
    ['TIP', 'tip', '提示'],
    ['IMPORTANT', 'important', '重要'],
    ['WARNING', 'warning', '警告'],
    ['CAUTION', 'caution', '注意'],
  ] as const;

  for (const [marker, kind, title] of kinds) {
    const bq = quote(paragraph(text(`[!${marker}]\n内容。`)));
    run([bq], '/website/zh-CN/docs/guide.md');

    expect(bq.data).toEqual({
      hName: 'aside',
      hProperties: { className: ['callout', `callout--${kind}`] },
    });
    expect(bq.children).toEqual([
      titleParagraph(title),
      paragraph(text('内容。')),
    ]);
  }
});

test('a marker alone in its paragraph leaves no empty paragraph behind', () => {
  const bq = quote(
    paragraph(text('[!WARNING]')),
    paragraph(text('Check the logs.')),
  );
  run([bq]);

  expect(bq.data).toEqual({
    hName: 'aside',
    hProperties: { className: ['callout', 'callout--warning'] },
  });
  expect(bq.children).toEqual([
    titleParagraph('Warning'),
    paragraph(text('Check the logs.')),
  ]);
});

test('a marker followed by a hard break leaves no break at the start of the body', () => {
  const bq = quote(
    paragraph(text('[!NOTE]'), { type: 'break' }, text('After the break.')),
  );
  run([bq]);

  expect(bq.data).toEqual({
    hName: 'aside',
    hProperties: { className: ['callout', 'callout--note'] },
  });
  expect(bq.children).toEqual([
    titleParagraph('Note'),
    paragraph(text('After the break.')),
  ]);
});

test('a callout inside a list item is converted', () => {
  const bq = quote(paragraph(text('[!IMPORTANT]\nInside a list.')));
  const list: MdNode = {
    type: 'list',
    children: [
      {
        type: 'listItem',
        children: [paragraph(text('Step 1.')), bq],
      },
    ],
  };
  run([list]);

  expect(bq.data).toEqual({
    hName: 'aside',
    hProperties: { className: ['callout', 'callout--important'] },
  });
  expect(bq.children).toEqual([
    titleParagraph('Important'),
    paragraph(text('Inside a list.')),
  ]);
});

test('a blockquote without a marker stays unchanged', () => {
  const bq = quote(paragraph(text('Just a plain quotation.')));
  const before = structuredClone(bq);
  run([bq]);

  expect(bq).toEqual(before);
  expect(bq.data).toBeUndefined();
});

test('a blockquote with an unknown alert kind stays unchanged', () => {
  const bq = quote(paragraph(text('[!INFO]\nNot a GitHub alert kind.')));
  const before = structuredClone(bq);
  run([bq]);

  expect(bq).toEqual(before);
  expect(bq.data).toBeUndefined();
});

test('a marker with words after it on the same line stays unchanged', () => {
  const bq = quote(paragraph(text('[!NOTE] like this')));
  const before = structuredClone(bq);
  run([bq]);

  expect(bq).toEqual(before);
  expect(bq.data).toBeUndefined();
});
