import { expect, test } from 'bun:test';
import { join } from 'node:path';
import { remarkDocLinks } from '../src/lib/remark-doc-links.js';

test("a machine translation's links stay in its language", () => {
  const link = { type: 'link', url: '../elements/list.md#props', children: [] };
  remarkDocLinks()({ type: 'root', children: [link] }, { path: join(process.cwd(), 'translations/ko/docs/goals.md') });
  expect(link.url).toBe('/ko/elements/list#props');
});

const rewrite = (node: Record<string, unknown>, { page = 'docs/goals.md', ...options }: { page?: string; base?: string } = {}) => {
  remarkDocLinks(options)({ type: 'root', children: [node] }, { path: join(process.cwd(), page) });
  return node;
};

const base = '/releases/1.0/';
const links: [string, string, string, { page?: string; base?: string }?][] = [
  ["a link to a page becomes the page's address", '../elements/list.md#props', '/elements/list#props'],
  ['a Chinese page links to Chinese pages', '../elements/list.md', '/zh-CN/elements/list', { page: 'zh-CN/docs/goals.md' }],
  ["a link to an index becomes its folder's address", '../docs/index.md', '/docs'],
  ['a link to a page is below the base', '../elements/list.md', '/releases/1.0/elements/list', { base }],
  ['a root link is below the base', '/playground', '/releases/1.0/playground', { base }],
  ['a root link below the base already is kept', '/releases/1.0/playground', '/releases/1.0/playground', { base }],
  ['a file outside the site is on GitHub', '../../docs/dev/architecture.md', 'https://github.com/longbridge/nsh/blob/main/docs/dev/architecture.md'],
  ['another site is kept', 'https://example.com/docs', 'https://example.com/docs'],
  ['a link within the page is kept', '#props', '#props'],
  ['an asset is kept', '../diagrams/x.svg', '../diagrams/x.svg'],
];
for (const [name, url, expected, options] of links) {
  test(name, () => {
    expect(rewrite({ type: 'link', url, children: [] }, options).url).toBe(expected);
    expect(rewrite({ type: 'definition', identifier: 'x', url }, options).url).toBe(expected);
  });
}

test('root URLs in raw HTML are below the base', () => {
  const value = '<img src="/diagrams/x.svg"><img src="//example.com/x.svg">';
  expect(rewrite({ type: 'html', value }, { base }).value).toBe(
    '<img src="/releases/1.0/diagrams/x.svg"><img src="//example.com/x.svg">',
  );
  expect(rewrite({ type: 'html', value }).value).toBe(value);
});
