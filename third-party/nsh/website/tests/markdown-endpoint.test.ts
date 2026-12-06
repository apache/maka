import { beforeAll, expect, test } from 'bun:test';
import { join } from 'node:path';

let rewriteMarkdownLinks: (body: string, file: string) => string;
const page = (path: string) => join(process.cwd(), path);
let base: string;
let site: string;

beforeAll(async () => {
  // `site.ts` reads Astro's base from `import.meta.env`; bun test has none.
  (import.meta as unknown as { env: Record<string, string | undefined> }).env.BASE_URL = '/releases/1.0/';
  ({ rewriteMarkdownLinks } = await import('../src/lib/markdown-endpoint'));
  const siteModule = await import('../src/lib/site');
  base = siteModule.BASE.replace(/\/$/, '');
  site = `${siteModule.SITE_URL}${base}`;
});

test("a machine translation's relative links stay in its language", () => {
  const body = '[List](../elements/list.md#props)';
  expect(rewriteMarkdownLinks(body, page('translations/ko/docs/goals.md'))).toBe(
    `[List](${site}/ko/elements/list.md#props)`,
  );
});

test('root content links become absolute Markdown URLs below the base', () => {
  const body = `[OTA](/docs/ota-updates) [List](/zh-CN/elements/list#props) [Based](${base}/modules/navigation)`;
  expect(rewriteMarkdownLinks(body, page('docs/app-updates.md'))).toBe(
    `[OTA](${site}/docs/ota-updates.md) [List](${site}/zh-CN/elements/list.md#props) [Based](${site}/modules/navigation.md)`,
  );
});

test("a root content link's trailing slash is dropped", () => {
  const body = '[OTA](/docs/ota-updates/) [List](/elements/list/#props)';
  expect(rewriteMarkdownLinks(body, page('docs/app-updates.md'))).toBe(
    `[OTA](${site}/docs/ota-updates.md) [List](${site}/elements/list.md#props)`,
  );
});

test('other root links become absolute below the base without a Markdown extension', () => {
  const body = `[Playground](/playground) [Gallery](/gallery) [Index](/llms.txt) [Based](${base}/playground)`;
  expect(rewriteMarkdownLinks(body, page('docs/platforms.md'))).toBe(
    `[Playground](${site}/playground) [Gallery](${site}/gallery) [Index](${site}/llms.txt) [Based](${site}/playground)`,
  );
});

test("a Chinese page's relative links stay in Chinese", () => {
  const body = '[List](../elements/list.md#props)';
  expect(rewriteMarkdownLinks(body, page('zh-CN/docs/goals.md'))).toBe(
    `[List](${site}/zh-CN/elements/list.md#props)`,
  );
});

test("a section's index link becomes the section's Markdown URL", () => {
  const body = '[Navigation](./navigation/index.md#routes)';
  expect(rewriteMarkdownLinks(body, page('docs/goals.md'))).toBe(
    `[Navigation](${site}/docs/navigation.md#routes)`,
  );
});

test('a link outside the website points to the repository file', () => {
  const body = '[Architecture](../../docs/dev/architecture.md#runtime)';
  expect(rewriteMarkdownLinks(body, page('docs/goals.md'))).toBe(
    '[Architecture](https://github.com/longbridge/nsh/blob/main/docs/dev/architecture.md#runtime)',
  );
});

test('external, protocol-relative, and fragment links stay unchanged', () => {
  const body = '[Web](https://example.com/docs) [CDN](//example.com/docs) [Mail](mailto:docs@example.com) [Section](#props)';
  expect(rewriteMarkdownLinks(body, page('docs/goals.md'))).toBe(body);
});
