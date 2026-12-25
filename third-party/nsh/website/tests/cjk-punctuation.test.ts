import { expect, test } from 'bun:test';
import { unified } from 'unified';
import remarkParse from 'remark-parse';
import remarkRehype from 'remark-rehype';
import rehypeStringify from 'rehype-stringify';
import { rehypeCjkPunctuation } from '../src/lib/rehype-cjk-punctuation.js';

async function render(markdown: string): Promise<string> {
  const file = await unified().use(remarkParse).use(remarkRehype).use(rehypeCjkPunctuation).use(rehypeStringify).process(markdown);
  return String(file).trim();
}

const halt = (mark: string) => `<span class="cjk-halt">${mark}</span>`;

test('a mark whose blank faces inline code is set at half width', async () => {
  expect(await render('长度，`px` 与「`rem`」')).toBe(`<p>长度${halt('，')}<wbr><code>px</code> 与「<code>rem</code>」</p>`);
  expect(await render('设置 `a`（可选）')).toBe(`<p>设置 <code>a</code>${halt('（')}可选）</p>`);
});

test('a mark after code keeps its blank before text and squeezes before another mark', async () => {
  expect(await render('设置 `a`，然后')).toBe('<p>设置 <code>a</code>，然后</p>');
  expect(await render('方法（`.p_4()`、`.bg(color)`）；在 TSX 中')).toBe(
    `<p>方法（<code>.p_4()</code>${halt('、')}<wbr><code>.bg(color)</code>${halt('）')}；在 TSX 中</p>`,
  );
});

test('full stops, question and exclamation marks keep their full width', async () => {
  expect(await render('设置 `a`。下一句')).toBe('<p>设置 <code>a</code>。下一句</p>');
  expect(await render('`a`。`b`')).toBe('<p><code>a</code>。<wbr><code>b</code></p>');
  expect(await render('是否？`a`')).toBe('<p>是否？<wbr><code>a</code></p>');
});

test('code inside a link or emphasis counts as code', async () => {
  expect(await render('见 [`Button`](x)、`Text`')).toBe(`<p>见 <a href="x"><code>Button</code></a>${halt('、')}<wbr><code>Text</code></p>`);
  expect(await render('调用，**`foo`**')).toBe(`<p>调用${halt('，')}<wbr><strong><code>foo</code></strong></p>`);
  expect(await render('调用 **`foo` 和**，然后')).toBe('<p>调用 <strong><code>foo</code> 和</strong>，然后</p>');
});

test('headings keep their text', async () => {
  expect(await render('## 状态，`useState`')).toBe(`<h2>状态${halt('，')}<wbr><code>useState</code></h2>`);
});

test('curly quotes are not full-width marks', async () => {
  expect(await render('`a`，“b”')).toBe('<p><code>a</code>，“b”</p>');
});

test('marks away from code, English text and code blocks are left alone', async () => {
  expect(await render('一次构建，全平台。English `code`, text.')).toBe('<p>一次构建，全平台。English <code>code</code>, text.</p>');
  expect(await render('```\n（`x`、\n```')).toBe('<pre><code>（`x`、\n</code></pre>');
});
