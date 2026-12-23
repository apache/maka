import { beforeAll, expect, test } from 'bun:test';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import {
  DOCS_GROUPS,
  GROUPS,
  compareSectionEntries,
  formatLlmsIndex,
  type LlmsPageEntry,
  type SectionId,
} from '../src/lib/docs-taxonomy';

let bodyWithoutFrontmatter: (content: string) => string;
let formatMarkdownForLlm: (
  body: string,
  options?: { compactDetails?: boolean; siteUrl?: string; base?: string },
) => string;

beforeAll(async () => {
  // `site.ts` reads Astro's base from `import.meta.env`; bun test has none when run standalone.
  const env = (import.meta as unknown as { env: Record<string, string | undefined> }).env;
  env.BASE_URL ??= '/';
  ({ bodyWithoutFrontmatter, formatMarkdownForLlm } = await import('../src/lib/markdown-endpoint'));
});

const ROOT = join(import.meta.dir, '..');

interface Front {
  title: string;
  description: string;
  order?: number;
  group?: string;
}

function loadSection(dir: string, section: SectionId, lang: 'en' | 'zh-CN'): Array<LlmsPageEntry & { order?: number }> {
  const entries = readdirSync(dir)
    .filter((name) => name.endsWith('.md'))
    .map((name) => {
      const slug = name.replace(/\.md$/, '');
      const text = readFileSync(join(dir, name), 'utf8');
      const match = text.match(/^---\r?\n([\s\S]*?)\r?\n---/);
      if (!match) throw new Error(`missing frontmatter in ${join(dir, name)}`);
      const front = Bun.YAML.parse(match[1]) as Front;
      const href = `/${lang === 'en' ? '' : `${lang}/`}${section}${slug === 'index' ? '' : `/${slug}`}`;
      return {
        section,
        slug,
        title: front.title,
        description: front.description,
        group: front.group,
        order: front.order,
        href,
      };
    });
  return entries.sort(compareSectionEntries);
}

function stripFencedCodeBlocks(markdown: string): string {
  return markdown.replace(/^[ \t]*```[\s\S]*?^[ \t]*```[ \t]*$/gm, '');
}

test('every docs page belongs to an explicit DOCS_GROUPS group with a unique integer order per group', () => {
  const allowed = new Set<string>(DOCS_GROUPS);
  const problems: string[] = [];
  for (const [label, dir] of [
    ['docs', join(ROOT, 'docs')],
    ['zh-CN/docs', join(ROOT, 'zh-CN', 'docs')],
  ] as const) {
    const seenOrders = new Map<string, string>();
    for (const page of loadSection(dir, 'docs', label === 'docs' ? 'en' : 'zh-CN')) {
      if (!page.group || !allowed.has(page.group)) {
        problems.push(`${label}/${page.slug}.md: invalid group ${String(page.group)}`);
      }
      if (typeof page.order !== 'number' || !Number.isInteger(page.order)) {
        problems.push(`${label}/${page.slug}.md: non-integer order ${String(page.order)}`);
      } else if (page.group) {
        const key = `${page.group}:${page.order}`;
        const prev = seenOrders.get(key);
        if (prev) problems.push(`${label}/${page.slug}.md: duplicate order ${page.order} in ${page.group} (same as ${prev})`);
        else seenOrders.set(key, `${page.slug}.md`);
      }
    }
  }
  expect(problems).toEqual([]);
});

test('en and zh-CN docs page sets, sidebar groups, and llms.txt order match strictly', () => {
  const enDocs = loadSection(join(ROOT, 'docs'), 'docs', 'en');
  const zhDocs = loadSection(join(ROOT, 'zh-CN', 'docs'), 'docs', 'zh-CN');

  // Exact set & order parity across locales
  expect(enDocs.map((p) => p.slug)).toEqual(zhDocs.map((p) => p.slug));
  expect(enDocs.slice(0, 4).map((p) => p.slug)).toEqual([
    'index',
    'installation',
    'getting-started',
    'project-structure',
  ]);

  // Groups appear once in DOCS_GROUPS order without splitting
  const seenGroups: string[] = [];
  for (const page of enDocs) {
    if (seenGroups[seenGroups.length - 1] !== page.group) seenGroups.push(page.group!);
  }
  expect(seenGroups).toEqual([...DOCS_GROUPS]);

  const en = [
    ...enDocs,
    ...loadSection(join(ROOT, 'elements'), 'elements', 'en'),
    ...loadSection(join(ROOT, 'modules'), 'modules', 'en'),
  ];
  const zhCN = [
    ...zhDocs,
    ...loadSection(join(ROOT, 'zh-CN', 'elements'), 'elements', 'zh-CN'),
    ...loadSection(join(ROOT, 'zh-CN', 'modules'), 'modules', 'zh-CN'),
  ];

  const output = formatLlmsIndex('# Native Shell\n', 'https://nsh.dev', { en, 'zh-CN': zhCN });
  const headings = [...output.matchAll(/^## (.+)$/gm)].map((m) => m[1]);
  expect(headings).toEqual([
    ...DOCS_GROUPS.map((g) => `Docs — ${GROUPS[g].en}`),
    'Elements',
    'Elements — Primitives',
    'Elements — Base',
    'API',
    ...DOCS_GROUPS.map((g) => `文档（中文） — ${GROUPS[g]['zh-CN']}`),
    '元素（中文）',
    '元素（中文） — 原语',
    '元素（中文） — Base',
    'API（中文）',
  ]);

  // Human sidebar order === /llms.txt order for both locales
  const enLlmsDocs = [...output.matchAll(/^- \[[^\]]+\]\(https:\/\/nsh\.dev(\/docs(?:\/[^)]+)?)\.md\):/gm)].map(
    (m) => m[1],
  );
  const zhLlmsDocs = [...output.matchAll(/^- \[[^\]]+\]\(https:\/\/nsh\.dev(\/zh-CN\/docs(?:\/[^)]+)?)\.md\):/gm)].map(
    (m) => m[1],
  );
  expect(enLlmsDocs).toEqual(enDocs.map((p) => p.href));
  expect(zhLlmsDocs).toEqual(zhDocs.map((p) => p.href));

  // Every English and Chinese page appears exactly once
  const linkCount = [...output.matchAll(/^- \[[^\]]+\]\(https:\/\/nsh\.dev\/[^)]+\.md\):/gm)].length;
  expect(linkCount).toBe(en.length + zhCN.length);
});

test('formatMarkdownForLlm splits compact llms-full.txt vs complete single-page .md and strips HTML wrappers', () => {
  const sample = [
    'Legend: <span class="status status--yes" role="img" aria-label="Yes"></span> Yes · <span class="status status--no" role="img" aria-label="No"></span> No.',
    '',
    '| Feature | NSH | Other |',
    '| --- | --- | --- |',
    '| iOS | <span class="status status--yes" role="img" aria-label="Yes"></span> 15+ | <span class="status status--no" role="img" aria-label="No"></span> |',
    '',
    '<div class="data-table">',
    '',
    '| Bench | Time |',
    '| --- | --- |',
    '| mount | 1 ms |',
    '',
    '</div>',
    '',
    '<!-- demo: el-plot-dual -->',
    '',
    '<details data-llms-summary="See full example at examples/demo.tsx.">',
    '<summary>Full example</summary>',
    '',
    '```tsx',
    'const x = 1;',
    '```',
    '</details>',
    '',
    '<details>',
    '<summary>Platform note</summary>',
    '',
    'Needs GTK 4.14+.',
    '</details>',
  ].join('\n');

  const compact = formatMarkdownForLlm(sample, { compactDetails: true, siteUrl: 'https://nsh.dev', base: '/' });
  expect(compact).toContain('Legend: Yes · No.');
  expect(compact).toContain('| iOS | Yes 15+ | No |');
  expect(compact).not.toContain('<span');
  expect(compact).not.toContain('<div');
  expect(compact).not.toContain('<!-- demo:');
  expect(compact).toContain('[Interactive demo](https://nsh.dev/play/index.html#el-plot-dual)');
  expect(compact).toContain('See full example at examples/demo.tsx.');
  expect(compact).not.toContain('const x = 1;');
  expect(compact).toContain('**Platform note**\n\nNeeds GTK 4.14+.');

  const complete = formatMarkdownForLlm(sample, { compactDetails: false, siteUrl: 'https://nsh.dev', base: '/' });
  expect(complete).toContain('**Full example**');
  expect(complete).toContain('const x = 1;');
  expect(complete).toContain('**Platform note**\n\nNeeds GTK 4.14+.');
  expect(stripFencedCodeBlocks(complete)).not.toContain('<details');
});

test('real comparison, performance-report, and plot docs export without raw HTML wrappers', () => {
  for (const rel of [
    'docs/comparison.md',
    'zh-CN/docs/comparison.md',
    'docs/performance-report.md',
    'elements/plot.md',
  ]) {
    const raw = bodyWithoutFrontmatter(readFileSync(join(ROOT, rel), 'utf8'));
    const exported = formatMarkdownForLlm(raw, { compactDetails: true, siteUrl: 'https://nsh.dev', base: '/' });
    const noCode = stripFencedCodeBlocks(exported);
    expect(noCode).not.toContain('<span class="status');
    expect(noCode).not.toContain('<div class="data-table">');
    expect(noCode).not.toContain('<div class="diagram-scroll">');
    expect(noCode).not.toContain('<!-- demo:');
  }
});

test('code blocks keep full 14px font size without nested em shrinkage', () => {
  const css = readFileSync(join(ROOT, 'src', 'styles', 'global.css'), 'utf8');
  expect(css).toContain('font-size: 1rem;');
  expect(css).not.toMatch(/pre code\s*\{[^}]*font-size:\s*0\.9\d*em/);
});
