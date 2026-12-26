import { afterAll, beforeAll, expect, spyOn, test } from 'bun:test';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { Effect } from '../src/lib/effects';
import { mosaic } from '../src/lib/mosaic';

const website = join(import.meta.dir, '..');
const play = join(website, 'public/play');

// `site.ts` reads the base once as it is loaded: it is set first.
(import.meta as unknown as { env: Record<string, string | undefined> }).env.BASE_URL ??= '/';
const { builtEffects, effectSource, loadEffects, mediaFiles, mediaHref, moreEffects, openings, photographers, pictureSets } = await import('../src/lib/effects');
const { lineHtml, sourceParts } = await import('../src/lib/effect-source');

let root: string;
const put = (path: string, content: string | object) => {
  const file = join(root, path);
  mkdirSync(join(file, '..'), { recursive: true });
  writeFileSync(file, typeof content === 'string' ? content : JSON.stringify(content));
};
const about = { name: 'Name', description: 'It moves.', goodFor: 'Good for tests.', use: 'showpiece', techniques: ['Drag'], stage: 'wide', height: 320, platforms: ['Web'], credit: { kind: 'own' } };
const by = (photographer: string, page: string) => ({ photographer, page, licence: 'A licence' });

beforeAll(() => {
  root = mkdtempSync(join(tmpdir(), 'nsh-effects-'));
  put('order.json', ['b', 'broken', 'a', 'gone', 'unsaid', 'uncredited', 'undated', 'a', 7, '../a']);
  put('photos/photos.json', { shore: { of: [by('Someone', 'https://example.com/1')] }, sheet: { of: [by('Someone', 'https://example.com/1'), by('Other', 'https://example.com/2'), by('Someone', 'https://example.com/3')] } });
  put('effects/a/App.tsx', '<Image src="/effects/photos/shore-small.webp" /> <Image src="/effects/photos/sheet.webp" />');
  put('effects/a/effect.json', { ...about, stage: 'phone' });
  for (const file of ['still.webp', 'loop.mp4', 'stage.webp']) put(`effects/a/${file}`, '');
  put('effects/b/App.tsx', '');
  put('effects/b/effect.json', { ...about, since: '0.12.0' });
  for (const file of ['stage.webp', 'stage-tall.webp', 'stage-square.webp']) put(`effects/b/${file}`, '');
  put('effects/broken/App.tsx', '');
  put('effects/broken/effect.json', '{');
  put('effects/unsaid/App.tsx', '');
  put('effects/unsaid/effect.json', { ...about, techniques: undefined });
  put('effects/undated/App.tsx', '');
  put('effects/undated/effect.json', { ...about, since: 12, squareTo: 5 });
  put('effects/uncredited/App.tsx', '');
  put('effects/uncredited/effect.json', { ...about, credit: { kind: 'inspired', title: 'Work' } });
});
afterAll(() => rmSync(root, { recursive: true }));

test('the catalog is read in its order, without an effect that cannot be read or lacks what its page needs', () => {
  const [b, a, ...more] = loadEffects(root);
  expect(more).toEqual([]);
  expect(b).toMatchObject({ id: 'b', demo: 'fx-b', since: '0.12.0', photos: [], media: { stage: 'effects/b/stage.webp', tall: 'effects/b/stage-tall.webp', square: 'effects/b/stage-square.webp' } });
  expect(a.media).toEqual({ poster: 'effects/a/still.webp', loop: 'effects/a/loop.mp4', stage: 'effects/a/stage.webp' });
  expect(mediaHref(a.media.poster!)).toBe('/effects/a/still.webp');
});

test('a page opens on the pictures its catalog has for the shapes of a stage', () => {
  const [b, a] = loadEffects(root);
  const own = { wide: '/effects/b/stage.webp', tall: '/effects/b/stage-tall.webp', square: '/effects/b/stage-square.webp' };
  expect(openings(b)).toEqual(own);
  expect(openings({ ...b, media: { ...b.media, short: 'effects/b/stage-short.webp', flat: 'effects/b/stage-flat.webp' } })).toEqual({ ...own, short: '/effects/b/stage-short.webp', flat: '/effects/b/stage-flat.webp' });
  // A phone's screen has one shape, and without a tall picture the wide one is for all.
  expect(openings(a)).toEqual({ wide: '/effects/a/stage.webp' });
  expect(openings({ ...b, media: { poster: 'effects/b/still.webp' } })).toEqual({ wide: '/effects/b/still.webp' });
});

test('pictures of a published set are named once, as the set, and not as photographs', () => {
  const set = { name: 'Things', page: 'https://example.com/things' };
  const photos = [by('Maker', 'https://example.com/a'), by('Maker', 'https://example.com/b')].map((photo) => ({ ...photo, set }));
  expect(pictureSets([...photos, by('Someone', 'https://example.com/1')])).toEqual([{ ...set, by: 'Maker', licence: 'A licence' }]);
  expect(photographers([...photos, by('Someone', 'https://example.com/1')])).toEqual([{ name: 'Someone', pages: ['https://example.com/1'] }]);
});

test('a catalog whose order or photographs cannot be read has no effects, and the log says so', () => {
  const warn = spyOn(console, 'warn').mockImplementation(() => {});
  const good = { 'order.json': readFileSync(join(root, 'order.json'), 'utf8'), 'photos/photos.json': readFileSync(join(root, 'photos/photos.json'), 'utf8') };
  try {
    for (const [file, content] of Object.entries(good)) {
      for (const broken of ['{', 'null', undefined]) {
        if (broken === undefined) rmSync(join(root, file));
        else put(file, broken);
        warn.mockClear();
        expect([file, broken, loadEffects(root)]).toEqual([file, broken, []]);
        expect(warn.mock.calls.flat().join()).toContain('no Effects pages');
      }
      put(file, content);
    }
    expect(loadEffects(root)).toHaveLength(2);
  } finally {
    warn.mockRestore();
  }
});

test('an effect whose links are not addresses on the web is left out, and the log says so', () => {
  const warn = spyOn(console, 'warn').mockImplementation(() => {});
  const other = mkdtempSync(join(tmpdir(), 'nsh-links-'));
  const write = (path: string, content: unknown) => {
    mkdirSync(join(other, path, '..'), { recursive: true });
    writeFileSync(join(other, path), typeof content === 'string' ? content : JSON.stringify(content));
  };
  const credit = (url: unknown, also?: unknown[]) => ({ ...about, credit: { kind: 'inspired', title: 'Work', creator: 'Someone', url, also } });
  const source = (url: unknown) => [{ title: 'More', creator: 'Other', url }];
  const good = 'https://example.com/1';
  try {
    write('order.json', ['some']);
    write('effects/some/App.tsx', '<Image src="/effects/photos/shore.webp" />');
    write('photos/photos.json', { shore: { of: [by('Someone', good)] } });
    for (const [effect, there] of [[credit(good, source(good)), 1], ...['javascript:alert(1)', 'http://example.com', '/shore', 'https://', '', 7].flatMap((bad) => [[credit(bad), 0], [credit(good, source(bad)), 0]])] as const) {
      write('effects/some/effect.json', effect);
      expect([effect, loadEffects(other).length]).toEqual([effect, there]);
    }
    expect(warn.mock.calls.flat().join()).toContain('left out some: effect.json has no valid credit');
    write('effects/some/effect.json', about);
    for (const bad of ['javascript:alert(1)', 'http://example.com', undefined]) {
      write('photos/photos.json', { shore: { of: [by('Someone', good), by('Other', bad as string)] } });
      warn.mockClear();
      expect([bad, loadEffects(other)]).toEqual([bad, []]);
      expect(warn.mock.calls.flat().join()).toContain('photos.json');
    }
  } finally {
    warn.mockRestore();
    rmSync(other, { recursive: true });
  }
});

test('an effect is left out where the site keeps the player or the photographs', () => {
  const warn = spyOn(console, 'warn').mockImplementation(() => {});
  const other = mkdtempSync(join(tmpdir(), 'nsh-ids-'));
  try {
    for (const id of ['play', 'photos', 'player']) {
      mkdirSync(join(other, 'effects', id), { recursive: true });
      writeFileSync(join(other, 'effects', id, 'App.tsx'), '');
      writeFileSync(join(other, 'effects', id, 'effect.json'), JSON.stringify(about));
    }
    mkdirSync(join(other, 'photos'));
    writeFileSync(join(other, 'photos/photos.json'), '{}');
    writeFileSync(join(other, 'order.json'), '["play","photos","player"]');
    expect(loadEffects(other).map(({ id }) => id)).toEqual(['player']);
    expect(warn.mock.calls.flat().join()).toContain('left out play: ');
  } finally {
    warn.mockRestore();
    rmSync(other, { recursive: true });
  }
});

test('an effect credits each photograph it shows once, by photographer', () => {
  expect(photographers(loadEffects(root)[1].photos)).toEqual([
    { name: 'Someone', pages: ['https://example.com/1', 'https://example.com/3'] },
    { name: 'Other', pages: ['https://example.com/2'] },
  ]);
});

test('an effect the player has no bundle of is left out', () => {
  const effects = loadEffects(root);
  const folder = mkdtempSync(join(tmpdir(), 'nsh-play-'));
  try {
    // Without a player the pages show the sources alone.
    expect(builtEffects(folder, effects)).toEqual(effects);
    mkdirSync(join(folder, 'demos'));
    writeFileSync(join(folder, 'index.html'), '');
    expect(builtEffects(folder, effects)).toEqual([]);
    for (const { demo } of effects.slice(0, 1)) writeFileSync(join(folder, 'demos', `${demo}.js`), '');
    expect(builtEffects(folder, effects)).toEqual(effects.slice(0, 1));
  } finally {
    rmSync(folder, { recursive: true });
  }
});

test("a source's lines keep their text, with one element for neighbors of a color", async () => {
  const line = [{ content: 'if', color: '#8250DF' }, { content: ' ', color: '#24292F' }, { content: 'else', color: '#8250df' }, { content: ' a<b&c', color: '#24292f' }];
  expect(lineHtml(line)).toBe('<span class="k">if else</span> a&lt;b&amp;c');

  const text = (html: string) => html.replace(/<[^>]+>/g, '').replace(/&lt;/g, '<').replace(/&amp;/g, '&');
  const code = 'import { mount } from "nsh";\nmount(() => <View />, 1 < 2 && 3);';
  // The page's part may be a comment alone.
  for (const source of ['', code, `${'// What it is.\n'.repeat(60)}${code}`]) {
    const { first, rest } = await sourceParts(source);
    expect(text(first + rest)).toBe(source);
    expect(first.split('\n').length).toBeLessThanOrEqual(40);
    expect(rest !== '').toBe(source.length > 200);
  }
  expect((await sourceParts(code)).first).toContain('<span class="k">');
});

test('more effects are the next on the wall, around its end, without the page itself', () => {
  const [first] = loadEffects(root);
  const all = ['a', 'b', 'c', 'd', 'e'].map((id): Effect => ({ ...first, id }));
  const after = (at: number, of = all) => moreEffects(of[at], of).map((effect) => effect.id);
  expect(after(0)).toEqual(['b', 'c', 'd']);
  expect(after(3)).toEqual(['e', 'a', 'b']);
  expect(after(1, all.slice(0, 2))).toEqual(['a']);
  expect(after(0, all.slice(0, 1))).toEqual([]);
});

test('the wall has a big tile and a tall one in each row, by turns on the left and on the right', () => {
  const six = ['big', 'tall', 'tall', 'big', 'big', 'tall'];
  expect(mosaic(6)).toEqual(six as never);
  for (let count = 0; count <= 13; count++) {
    const tiles = mosaic(count);
    expect(tiles).toHaveLength(count);
    // Every row's three columns are full.
    const spans = tiles.map((tile) => ({ big: 2, tall: 1, full: 3 })[tile]);
    for (let i = 0; i < count; i += 2) expect(spans[i] + (spans[i + 1] ?? 0)).toBe(3);
    // One more effect moves none of the pairs before it.
    expect(tiles.slice(0, count - (count % 2))).toEqual(mosaic(count + 1).slice(0, count - (count % 2)));
  }
});

test('the built pages, sitemap and llms.txt list the same effects', () => {
  const dist = join(website, process.env.SITE_TEST_DIST ?? 'dist');
  // What the catalog says is compared as text: a page writes `'` and `&` as entities.
  const plain = (html: string) => html.replace(/&(?:#(\d+)|(lt|gt|quot|apos));/g, (_, code, name) => (code ? String.fromCharCode(Number(code)) : { lt: '<', gt: '>', quot: '"', apos: "'" }[name as 'lt']!)).replace(/&amp;/g, '&');
  const read = (file: string) => readFileSync(join(dist, file), 'utf8');
  const effects = builtEffects(play);
  for (const file of ['effects/index.html', 'zh-CN/effects/index.html', 'effects.md']) expect(existsSync(join(dist, file))).toBe(effects.length > 0);
  for (const { id, photos } of effects) {
    const page = read(`effects/${id}/index.html`);
    expect(page).toContain('class="effect__credit"');
    // A page that holds only the first lines links the rest where no script brings it.
    const code = page.slice(page.indexOf('data-code'));
    if (existsSync(join(dist, 'effects', id, 'source.json'))) expect(code).toMatch(new RegExp(`<noscript>\\s*<p>\\s*<a href="[^"]*/effects/${id}\\.md"`));
    // The Chinese wall leads to the one page there is.
    for (const wall of ['effects/index.html', 'zh-CN/effects/index.html']) expect(read(wall)).toMatch(new RegExp(`href="[^"]*(?<!zh-CN)/effects/${id}"[^>]* data-effect="${id}"`));
    expect(existsSync(join(dist, 'zh-CN/effects', id))).toBe(false);
    expect(read('sitemap.xml')).toContain(`/effects/${id}</loc></url>`);
    expect(read('sitemap.xml')).not.toContain(`/zh-CN/effects/${id}`);
    expect(read('llms.txt')).toContain(`/effects/${id}.md)`);
    expect(read(`effects/${id}.md`)).toContain('## Source');
    expect(read(`effects/${id}/source.txt`)).toBe(`${effectSource(id)}\n`);
    for (const { name, pages } of photographers(photos)) {
      expect(plain(page)).toContain(name);
      for (const href of pages) expect(plain(page)).toContain(`href="${href}"`);
    }
  }
  for (const { id, file } of mediaFiles()) expect(existsSync(join(dist, 'effects', id, file))).toBe(true);
});
