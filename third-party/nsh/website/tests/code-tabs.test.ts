import { expect, test } from 'bun:test';
import rehypeStringify from 'rehype-stringify';
import remarkParse from 'remark-parse';
import remarkRehype from 'remark-rehype';
import { unified } from 'unified';
import { remarkCodeTabs, stripTabsMeta, tabLabel } from '../src/lib/remark-code-tabs.js';

// Consecutive fences marked `tabs` become one tab group; the raw Markdown the
// `.md` endpoints and llms-full.txt print keeps them as plain blocks.

const SOURCE = [
  'Intro.',
  '',
  '```tsx tabs',
  '<View />',
  '```',
  '',
  '```rust tabs',
  'view()',
  '```',
  '',
  'Between.',
  '',
  '```tsx',
  'plain()',
  '```',
  '',
  '```sh tabs title="x"',
  'nsh run',
  '```',
  '',
].join('\n');

async function render(markdown: string, path = 'elements/view.md') {
  const file = await unified()
    .use(remarkParse)
    .use(remarkCodeTabs)
    .use(remarkRehype)
    .use(rehypeStringify)
    .process({ value: markdown, path });
  return String(file);
}

test('consecutive tabbed fences become one accessible group', async () => {
  const html = await render(SOURCE);
  expect(html.match(/data-code-tabs/g)?.length).toBe(2);
  expect(html).toContain('role="tablist"');
  expect(html).toContain('aria-label="Language"');
  // The TSX tab comes first and is selected; Rust is second and hidden.
  expect(html).toMatch(/<button[^>]*aria-selected="true"[^>]*data-tab="tsx"[^>]*>TSX<\/button><button[^>]*aria-selected="false"[^>]*data-tab="rust"[^>]*>Rust<\/button>/);
  expect(html).toMatch(/role="tabpanel"[^>]*data-tab="rust"[^>]*hidden/);
  expect(html).toMatch(/role="tabpanel"[^>]*data-tab="tsx"(?![^>]*hidden)/);
  // Each tab names its panel and each panel its tab.
  expect(html).toContain('aria-controls="code-tabs-1-panel-0"');
  expect(html).toContain('aria-labelledby="code-tabs-1-tab-0"');
  // An unmarked fence stays a plain block; a lone marked fence is a group of one.
  expect(html).toContain('<pre><code class="language-tsx">plain()');
  expect(html).toMatch(/data-tab="sh"[^>]*>Shell<\/button>/);
});

test('Chinese pages label the tab list in Chinese', async () => {
  expect(await render(SOURCE, 'zh-CN/elements/view.md')).toContain('aria-label="语言"');
});

test('labels name the language', () => {
  expect(tabLabel('rust')).toBe('Rust');
  expect(tabLabel('tsx')).toBe('TSX');
  expect(tabLabel('swift')).toBe('Swift');
  expect(tabLabel(undefined)).toBe('Text');
});

test('the raw Markdown keeps every block, without the tabs word', () => {
  const plain = stripTabsMeta(SOURCE);
  expect(plain).toContain('```rust\nview()');
  expect(plain).toContain('```tsx\n<View />');
  expect(plain).toContain('```sh title="x"\nnsh run');
  expect(plain).not.toMatch(/\btabs\b/);
});

const NAMED = [
  '```sh tabs tab="macOS / Linux"',
  'curl -fsSL https://nsh.dev/install.sh | sh',
  '```',
  '',
  '```powershell tabs tab=Scoop',
  'scoop install nsh',
  '```',
  '',
].join('\n');

test('a fence can name its tab', async () => {
  const html = await render(NAMED, 'docs/installation.md');
  expect(html.match(/data-code-tabs/g)?.length).toBe(1);
  expect(html).toContain('aria-label="Options"');
  expect(html).toMatch(/data-tab="tab:macos-linux"[^>]*>macOS \/ Linux<\/button>/);
  expect(html).toMatch(/data-tab="tab:scoop"[^>]*>Scoop<\/button>/);
  // The name is not left in the code block's meta.
  expect(html).not.toMatch(/tab=("macOS|Scoop)/);
  expect(await render(NAMED, 'zh-CN/docs/installation.md')).toContain('aria-label="选项"');
});

test('the raw Markdown labels named blocks', () => {
  const plain = stripTabsMeta(NAMED);
  expect(plain).toContain('**macOS / Linux**:\n\n```sh\ncurl');
  expect(plain).toContain('**Scoop**:\n\n```powershell\nscoop install nsh');
  expect(plain).not.toMatch(/\btabs?\b|tab=/);
});
