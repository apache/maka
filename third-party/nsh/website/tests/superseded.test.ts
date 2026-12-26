import { afterAll, beforeAll, expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { builtFiles, pagesOf, supersededBy, writeRedirects } from '../scripts/superseded.js';

let dir: string;
let target: string;

beforeAll(() => {
  dir = mkdtempSync(join(tmpdir(), 'nsh-superseded-'));
  target = join(dir, 'target');
  for (const file of [
    'index.html', '404.html', 'robots.txt', 'llms.txt', 'sitemap.xml', 'brand/mark.png',
    'docs/index.html', 'docs.md', 'docs/ios/index.html', 'docs/ios.md',
    'zh-CN/index.html', 'zh-CN/docs/index.html', 'zh-CN/apps/index.html',
    'play/index.html', 'play/gallery/notes.txt',
    'apps/index.html', 'ja/index.html', 'versions/main/index.html',
  ]) {
    mkdirSync(dirname(join(target, file)), { recursive: true });
    writeFileSync(join(target, file), file);
  }
});

afterAll(() => rmSync(dir, { recursive: true, force: true }));

/** Writes one replaced patch's redirects and returns a reader of its files. */
function redirects(name: string, pages: string[], base = '/versions/v0.10.1/') {
  const out = join(dir, name);
  writeRedirects({ out, pages, target, base });
  return (file: string) => readFileSync(join(out, file), 'utf8');
}

test('supersededBy maps every replaced patch to the newest of its minor', () => {
  expect([...supersededBy(['v0.11.0', 'v0.10.1', 'v0.10.0', 'v0.7.2', 'v0.7.1', 'v0.7.0', 'v0.1.0'])]).toEqual([
    ['v0.10.0', 'v0.10.1'],
    ['v0.7.1', 'v0.7.2'],
    ['v0.7.0', 'v0.7.2'],
  ]);
});

test('supersededBy keeps the same minor of two majors apart', () => {
  expect(supersededBy(['v1.1.0', 'v0.1.2']).size).toBe(0);
});

test('builtFiles names a Markdown file’s page and Markdown address', () => {
  expect(builtFiles('docs/ios.md')).toEqual(['docs/ios/index.html', 'docs/ios.md']);
  expect(builtFiles('zh-CN/docs/index.md')).toEqual(['zh-CN/docs/index.html', 'zh-CN/docs.md']);
});

test('pagesOf lists the pages and text addresses, without what only the root has', () => {
  expect(pagesOf(target, ['versions', 'apps', 'zh-CN/apps', 'ja']).sort()).toEqual([
    'docs.md', 'docs/index.html', 'docs/ios.md', 'docs/ios/index.html', 'index.html', 'llms.txt',
    'play/index.html', 'zh-CN/docs/index.html', 'zh-CN/index.html',
  ]);
});

test('a page opens the same page of the newest patch, query and hash kept', () => {
  const read = redirects('same', ['index.html', 'docs/ios/index.html']);
  const page = read('docs/ios/index.html');
  expect(page).toContain('location.replace("/versions/v0.10.1/docs/ios/"+location.search+location.hash)');
  expect(page).toContain('<noscript><meta http-equiv="refresh" content="0;url=/versions/v0.10.1/docs/ios/"></noscript>');
  expect(read('index.html')).toContain('location.replace("/versions/v0.10.1/"+');
});

test('a page goes to the root when the newest patch is the latest release', () => {
  const read = redirects('latest', ['index.html', 'docs/ios/index.html'], '/');
  expect(read('index.html')).toContain('location.replace("/"+');
  expect(read('docs/ios/index.html')).toContain('location.replace("/docs/ios/"+');
});

test('a Markdown address says where the text is', () => {
  const read = redirects('text', ['docs/ios.md', 'llms.txt']);
  expect(read('docs/ios.md')).toBe('This page moved to https://nsh.dev/versions/v0.10.1/docs/ios.md\n');
  expect(read('llms.txt')).toBe('This page moved to https://nsh.dev/versions/v0.10.1/llms.txt\n');
});

test('a page the newest patch no longer has goes to the nearest one above it', () => {
  const read = redirects('gone', ['docs/gone/index.html', 'docs/gone.md', 'zh-CN/modules/gone/index.html', 'modules/gone/index.html']);
  expect(read('docs/gone/index.html')).toContain('location.replace("/versions/v0.10.1/docs/"+');
  expect(read('docs/gone.md')).toBe('This page moved to https://nsh.dev/versions/v0.10.1/docs.md\n');
  expect(read('zh-CN/modules/gone/index.html')).toContain('location.replace("/versions/v0.10.1/zh-CN/"+');
  expect(read('modules/gone/index.html')).toContain('location.replace("/versions/v0.10.1/"+');
});
